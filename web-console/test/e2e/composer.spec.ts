import { choose, connectRemote, connectionAction, createBoundSession, openEmptySession, openExistingSession } from './shell-actions';
import { routeWorkspaceHost } from './workspace-host';
import { expect, test, type Locator } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { wireProbe } from './wire-probe';
import { statusIdentity } from '../../../protocol/app-server/projection';

test('Goal and reminder edits use the exact paused revisions returned to the model', async ({ page }) => {
  const fixture = await startDogfood('web_goal_schedule_cas');
  const wire = await wireProbe(page);
  let passed = false;
  try {
    const session = await createBoundSession(fixture);
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openExistingSession(page, session);
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Create and pause a release Goal and a weekly release reminder');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await expect(page.getByText('Release Goal and reminder paused.', { exact: true })).toBeVisible({ timeout: 30_000 });

    // The provider uses each creation receipt for the pause and validates the
    // increment. The browser must continue from those same native objects.
    const { requests } = await fixture.control('requests');
    expect(requests).toHaveLength(5);
    const messages: { role: string; tool_call_id?: string; content: string }[] = requests[4].body.messages;
    const receipt = (id: string) => {
      const result = messages.find(message => message.role === 'tool' && message.tool_call_id === id);
      if (!result) throw new Error(`Missing receipt for ${id}`);
      return JSON.parse(result.content);
    };
    const { goal } = receipt('goal-pause');
    const schedule = receipt('schedule-pause');
    const dock = page.getByRole('region', { name: 'Goal', exact: true });
    await expect(dock).toContainText('Paused Goal');
    await expect(dock).toContainText('Prepare the weekly release');
    await dock.getByRole('button', { name: 'Edit goal objective' }).click();
    const objective = dock.getByRole('textbox', { name: 'Goal objective' });
    await objective.fill('Prepare the weekly release notes');
    await objective.press('Enter');
    await expect(dock).toContainText('Prepare the weekly release notes');
    expect(wire.requests.filter(row => row.method === 'goal/control').at(-1)?.params.control).toEqual({
      action: 'mutate', expected: { id: goal.id, revision: String(goal.revision) },
      mutation: { action: 'edit', objective: 'Prepare the weekly release notes' },
    });

    await page.getByRole('navigation', { name: 'Primary navigation' }).getByRole('button', { name: 'Scheduled Tasks' }).click();
    await page.getByRole('group', { name: 'Task status' }).getByRole('button', { name: 'Paused' }).click();
    const row = page.getByRole('button', { name: /Weekly release/ });
    await expect(row).toContainText('Selected conversation');
    await row.click();
    const tasks = page.getByRole('complementary', { name: 'Task details' });
    await expect(tasks.getByRole('textbox', { name: 'Task instruction' })).toHaveValue('Review the release checklist');
    await expect(tasks.getByRole('combobox', { name: 'Destination' })).toContainText('Keep current destination · Selected conversation');
    const targets = [['new_once', 'Create one conversation and reuse it'], ['new', 'New conversation every time']] as const;
    for (const [index, [target, label]] of targets.entries()) {
      await choose(tasks, 'Destination', label);
      await tasks.getByRole('button', { name: 'Save changes', exact: true }).click();
      await expect(row).toContainText(label);
      await expect(tasks.getByRole('combobox', { name: 'Destination' })).toContainText(`Keep current destination · ${label}`);
      expect(wire.requests.filter(request => request.method === 'schedule/command').at(-1)?.params.command.mutation).toEqual({
        type: 'edit', action: 'update', id: schedule.id, revision: String(schedule.revision + index), target,
      });
    }
    passed = true;
  } finally {
    if (!passed) console.error(fixture.diagnostics());
    await stopDogfoodPage(page, fixture, passed);
  }
});

test('native Todo, Goal and Queue docks follow the real App Server through control, loss and reload', async ({ page }) => {
  const fixture = await startDogfood('web_composer_context');
  const wire = await wireProbe(page);
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
  const connect = async () => {
    await connectRemote(page, `${fixture.endpoint}/`, fixture.token);
    await expect(page.getByLabel('Access token')).toBeHidden();
  };
  const message = page.getByRole('textbox', { name: 'Message', exact: true });
  const todo = page.getByRole('region', { name: 'To-dos' });
  const goal = page.getByRole('region', { name: 'Goal' });
  const queue = page.getByRole('region', { name: 'Queue' });
  let sessionId: string;
  const checkpoint = async () => wire.read('session/checkpoint', await wire.attachedTarget(sessionId));
  const revision = async () => BigInt((await checkpoint()).checkpoint.snapshot.goal!.current!.reference.revision);
  const aligned = async (docks: Locator[]) => {
    // ResizeObserver and the Harness grid transition settle independently of
    // the viewport call. Observe the geometry contract, never sleep for it.
    for (const dock of docks) {
      await expect.poll(async () => {
        const card = (await page.locator('[data-composer-card]').boundingBox())!;
        const box = (await dock.boundingBox())!;
        return Math.max(Math.abs(box.width - (card.width - 32)), Math.abs(box.x + box.width / 2 - (card.x + card.width / 2)));
      }).toBeLessThanOrEqual(1);
    }
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  };
  let passed = false;
  try {
    await routeWorkspaceHost(page, fixture);
    await page.goto('/'); await connect();
    sessionId = await openEmptySession(page, fixture, 'Workspace A');
    await expect(page.getByLabel('Session location', { exact: true })).toHaveCount(0);
    // Composed Todo with no current list stays a distinct native fact, and its
    // ordinary visual result is the same as extension absence: no dock at all.
    // Measured, not asserted from the DOM alone — the composer stack must reserve
    // no Todo height, wrapper or separator while the current list is empty.
    await expect(todo).toHaveCount(0);
    await expect(page.getByText('No current tasks')).toHaveCount(0);
    await expect(page.locator('[data-todo-state]')).toHaveCount(0);
    await expect(goal).toHaveCount(0); await expect(queue).toHaveCount(0);
    await expect(page.locator('[data-composer-context-stack] > *')).toHaveCount(1);
    await expect(page.locator('[data-composer-context-stack] > [data-context-seat]')).toHaveCount(0);
    const stackGeometry = () => page.locator('[data-composer-context-stack]').evaluate(element => {
      const stack = element.getBoundingClientRect();
      const first = element.firstElementChild!.getBoundingClientRect();
      const last = element.lastElementChild!.getBoundingClientRect();
      return { lead: Math.round(first.y - stack.y), trail: Math.round(stack.y + stack.height - last.y - last.height) };
    });
    // The stack contains only the Composer seat (an idle Context seat renders
    // nothing), with its 6px
    // leading rhythm; no empty Todo wrapper or trailing height remains.
    expect(await stackGeometry()).toEqual({ lead: 6, trail: 0 });
    await page.screenshot({ path: 'test-results/composer-no-todo-dock.png', fullPage: true });

    await message.fill('Plan the composer docks'); await page.getByRole('button', { name: 'Send', exact: true }).click();
    await expect(page.getByText('Plan recorded.', { exact: true })).toBeVisible();
    await expect(todo).toHaveAttribute('data-todo-state', 'current');
    await expect(todo.getByRole('button', { expanded: false })).toContainText(/1 in progress\s·\s1 pending/);
    // Real composed Agent Status, placed only by the runtime-published anchors it
    // carries: every composition renders exactly once, subordinate to its own
    // anchor row, and never repeats under later messages.
    const notes = page.getByRole('note', { name: 'Agent Status', includeHidden: true });
    await expect(notes).not.toHaveCount(0);
    // Status projection can arrive after Todo/final text. Its first annotation
    // owns a disclosure beside its hidden body, not the adjacent message owner.
    const statusProcess = notes.first().locator('xpath=ancestor::*[./*[@data-turn-process]][1]').locator(':scope > [data-turn-process]');
    await expect(statusProcess).toHaveCount(1);
    if (await statusProcess.getAttribute('aria-expanded') === 'false') await statusProcess.click();
    await expect(notes.first()).toBeVisible();
    const placement = async () => page.locator('[data-agent-status]').evaluateAll(nodes =>
      nodes.map(node => [node.getAttribute('data-agent-status'), node.closest('[data-chat-anchor-key]')?.getAttribute('data-chat-anchor-key') ?? null] as const));
    const placed = await placement();
    expect(new Set(placed.map(([id]) => id)).size).toBe(placed.length);
    expect(placed.every(([, anchor]) => anchor !== null)).toBe(true);
    await notes.first().getByRole('button').click();
    await page.screenshot({ path: 'test-results/agent-status-annotation.png', fullPage: true });
    // The canonical Agent Status Context message never reappears as ordinary chat:
    // its model-facing rendered prose is nowhere in the conversation column, and no
    // "Current context" disclosure carries it.
    const conversation = page.getByLabel('Canonical conversation');
    await expect(conversation).not.toContainText('Timezone:');
    await expect(conversation).not.toContainText('<system-reminder>');
    await todo.getByRole('button', { expanded: false }).click();
    await expect(todo.locator('li')).toHaveCount(2);
    await expect(todo.locator('li').nth(0)).toHaveAttribute('data-status', 'in_progress');
    await expect(todo.locator('li').nth(0)).toContainText('Binding native Todo');
    await expect(todo.locator('li').nth(1)).toHaveAttribute('data-status', 'pending');
    await expect(todo.locator('li').nth(1)).toHaveText('Render the Goal dock');

    await message.fill('Keep working until the docks are verified'); await page.getByRole('button', { name: 'Send', exact: true }).click();
    // The model created the Goal inside this Human attempt, which started no
    // nested execution. After that attempt settled, the ordinary admission
    // owner admitted exactly one autonomous round; its provider response is
    // held open here.
    await fixture.gate('goal-round');
    await expect(goal).toContainText('Active Goal');
    await expect(goal).toContainText('Verify the composer docks');
    await expect(goal).toContainText('1/10 rounds');
    await goal.getByRole('button', { name: 'Edit round budget' }).click();
    const budget = goal.getByRole('spinbutton', { name: 'Autonomous round budget' });
    await budget.fill('1'); await budget.press('Enter');
    await expect(goal).toContainText('1/1 rounds');
    const activity = page.locator('[data-goal-activity]').filter({ hasText: 'Goal started' });
    await expect(activity).toHaveCount(1);
    // Goal state and transcript reads publish independently. Reveal the exact
    // historical owner only after its activity has arrived.
    const process = activity.locator('xpath=ancestor::*[@data-turn-process-owner][1]').locator(':scope > [data-turn-process]');
    await expect(process).toHaveCount(1);
    // That attempt has settled durably, but its process view publishes on its
    // own read. Only a settled process is toggleable, and only then are its
    // steps grouped (collapsed) as in Harness, so reveal both once it settles.
    await expect(process).toBeEnabled();
    if (await process.getAttribute('aria-expanded') === 'false') await process.click();
    const step = page.locator('[data-step-process]').filter({ has: activity }).last().locator(':scope > button');
    if (await step.getAttribute('aria-expanded') === 'false') await step.click();
    await expect(activity).toBeVisible();
    const details = activity.locator('[data-disclosure-row]');
    await expect(details).toBeVisible();
    await details.click();
    await expect(activity.locator('[data-tool-details]')).toContainText('Verify the composer docks');
    await expect(activity.locator('[data-tool-details]')).toContainText('0 / 10');
    await expect(activity).not.toContainText('Execution details');
    await expect(activity).not.toContainText('native.create_goal');
    await page.screenshot({ path: '/tmp/rustx-native-goal-app.png' });
    await details.click();
    await expect(page.getByRole('button', { name: 'Stop', exact: true })).toBeVisible();
    await message.fill('Queued during the Goal round'); await page.getByRole('button', { name: 'Queue', exact: true }).click();
    // Acceptance and native publication arrive independently. Reveal a count
    // disclosure when it appears, then wait for the exact authoritative row.
    const queueDisclosure = queue.getByRole('button', { expanded: false });
    await expect.poll(async () => {
      if (await queueDisclosure.isVisible()) await queueDisclosure.click();
      return queue.locator('[data-inbound-sequence]').filter({ hasText: 'Queued during the Goal round' }).isVisible();
    }).toBe(true);
    await expect(queue.locator('[data-inbound-sequence]')).toContainText('Queued during the Goal round');
    await expect(queue.locator('[data-submission-echo]')).toHaveCount(0);
    const order = () => page.locator('[data-composer-context-stack] > *').evaluateAll(nodes => nodes.map(node => node.getAttribute('aria-label') ?? (node.hasAttribute('data-context-seat') ? 'Context' : node.querySelector('[data-composer-card]') ? 'Composer' : 'unknown')));
    expect(await order()).toEqual(['To-dos', 'Goal', 'Queue', 'Composer']);
    await aligned([todo, goal, queue]);

    // Native mutation while the provider gate prevents claim. Both controls
    // must converge by authoritative reread; no extra provider step is allowed.
    await queue.getByRole('button', { name: 'Edit', exact: true }).click();
    await queue.getByRole('textbox', { name: 'Edit queued message' }).fill('Edited during the Goal round');
    await queue.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(queue.locator('[data-inbound-sequence]')).toContainText('Edited during the Goal round');
    await expect(queue.getByRole('textbox')).toHaveCount(0);
    const beforeRemoval = wire.responses.length;
    await queue.getByRole('button', { name: 'Remove', exact: true }).click();
    await expect(queue).toHaveCount(0);
    // A removal settles by an authoritative reread: after its acknowledgement
    // the client rereads the checkpoint and subscribes again, and until then
    // the composer offers only Stop in the primary button's place. Queue only
    // once that reread follows the Session, so the gesture cannot land on Stop.
    await expect.poll(() => {
      const after = wire.responses.slice(beforeRemoval).map(row => row.method);
      const removed = after.indexOf('inbound/remove');
      return removed >= 0 && after.indexOf('session/subscribe', removed) > removed;
    }).toBe(true);
    await message.fill('Queued during the Goal round'); await page.getByRole('button', { name: 'Queue', exact: true }).click();
    await expect(queue.locator('[data-inbound-sequence]')).toContainText('Queued during the Goal round');
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(page.locator('[data-harness-frame]')).toHaveAttribute('data-sidebar-collapsed', 'true');
    await aligned([todo, goal, queue]);
    await expect(queue.getByRole('button', { name: 'Edit', exact: true })).toBeVisible();
    await expect(queue.getByRole('button', { name: 'Remove', exact: true })).toBeVisible();
    await page.screenshot({ path: 'test-results/queue-mobile.png', fullPage: true });
    await page.setViewportSize({ width: 1280, height: 900 });
    await queue.getByRole('button', { name: 'Edit', exact: true }).click();
    await queue.getByRole('textbox', { name: 'Edit queued message' }).fill('Draft that must not change admitted work');
    await fixture.release('goal-round');
    await expect(page.getByText('Queued input handled.', { exact: true })).toBeVisible();
    // Native adoption displays the committed message while preserving the unsaved QueueDock draft until explicit discard.
    await expect(page.getByLabel('Canonical conversation').getByText('Draft that must not change admitted work', { exact: true })).toHaveCount(0);
    await expect(queue.getByRole('textbox', { name: 'Edit queued message' })).toHaveValue('Draft that must not change admitted work');
    await expect(queue.getByRole('button', { name: 'Save', exact: true })).toBeDisabled();
    await expect(queue.getByRole('button', { name: 'Copy draft', exact: true })).toBeEnabled();
    await queue.getByRole('button', { name: 'Discard draft', exact: true }).click();
    await expect(queue).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeVisible();

    await expect(goal).toContainText('Disarmed Goal');
    const exhausted = await revision();
    const resume = goal.getByRole('button', { name: 'Resume goal' });
    const pause = goal.getByRole('button', { name: 'Pause goal' });
    await expect(pause).toHaveCount(0);
    await resume.click();
    await expect(goal.getByRole('alert')).toContainText('No autonomous rounds remain');
    expect(await revision()).toBe(exhausted);
    await goal.getByRole('button', { name: 'Edit round budget' }).click();
    await expect(budget).toBeFocused(); await budget.fill('200'); await budget.press('Enter');
    await expect(goal).toContainText('1/200 rounds');
    await expect(goal).toContainText('Disarmed Goal');
    expect(await revision()).toBe(exhausted + 1n);
    await resume.click();
    await fixture.gate('resumed-round');
    await expect(goal).toContainText('Active Goal');
    await expect(goal).toContainText('2/200 rounds');
    await expect(resume).toHaveCount(0);
    const active = await revision();
    await pause.click();
    await expect(goal).toContainText('Paused Goal');
    await expect(pause).toHaveCount(0);
    expect(await revision()).toBe(active + 1n);
    await fixture.release('resumed-round');
    await expect(page.getByText('Resumed work. Second round finished.', { exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeVisible();
    await goal.getByRole('button', { name: 'Edit goal objective' }).click();
    const objective = goal.getByRole('textbox', { name: 'Goal objective' });
    await objective.fill('Verify the composer docks end to end'); await objective.press('Enter');
    await expect(goal).toContainText('Verify the composer docks end to end');
    await expect(goal.getByRole('button', { name: 'Edit goal objective' })).toBeFocused();
    const settledSnapshot = (await checkpoint()).checkpoint.snapshot;
    const settled = BigInt(settledSnapshot.goal!.current!.reference.revision);
    const settledStatuses = settledSnapshot.statuses;
    if (!settledStatuses) throw new Error('The settled native checkpoint must retain its status history.');
    const settledStatusIds = settledStatuses.map(statusIdentity).sort();
    expect(settledStatusIds.length).toBeGreaterThan(0);
    // Status history and the bounded transcript page are independent native
    // windows. Page in every status anchor, then open its exact completed
    // Attempt; expansion is presentation-local and must be repeated after load.
    const revealStatusPlacement = async () => {
      await expect.poll(async () => {
        const earlier = page.getByRole('button', { name: 'Load earlier', exact: true });
        if (await earlier.isVisible() && await earlier.isEnabled()) await earlier.click();
        return (await placement()).map(([id]) => id).sort();
      }).toEqual(settledStatusIds);
      for (const attempt of new Set(settledStatuses.map(status => status.attempt_id))) {
        const owner = JSON.stringify([settledSnapshot.conversation_id, attempt]);
        const disclosure = page.locator(`[data-turn-process=${JSON.stringify(owner)}]`);
        await expect(disclosure).toBeEnabled();
        if (await disclosure.getAttribute('aria-expanded') === 'false') await disclosure.click();
      }
      for (const id of settledStatusIds) await expect(page.locator(`[data-agent-status=${JSON.stringify(id)}]`)).toBeVisible();
    };
    await revealStatusPlacement();
    const beforeDisconnect = await placement();
    const resumed = settledStatuses.filter(status => !placed.some(([id]) => id === statusIdentity(status)));
    expect(resumed).toHaveLength(1);
    const inbound = resumed[0]!.opportunities.fresh_inbound?.target_message_id;
    expect(inbound).toBeTruthy();
    expect(beforeDisconnect).toEqual([...placed, [statusIdentity(resumed[0]!), 'message:' + inbound]]);

    // Current domain state never becomes configuration or browser recovery input.
    const settings = readFileSync(fixture.settings, 'utf8');
    expect(settings).toContain('[agent.plugins.goal]\nenabled = true');
    expect(settings).not.toMatch(/Verify the composer docks|Bind native Todo|Queued during/);
    expect(await page.evaluate(() => JSON.stringify(localStorage))).not.toMatch(/Verify the composer docks|Bind native Todo|Queued during/);

    await connectionAction(page, 'Disconnect');
    await expect(page.locator('button[data-phase=disconnected]')).toBeVisible();
    await expect(goal.getByRole('button', { name: 'Resume goal' })).toBeDisabled();
    await connectionAction(page, 'Reconnect');
    await expect(page.getByLabel('Access token')).toBeHidden();
    await expect(goal).toContainText('Paused Goal'); await expect(goal).toContainText('2/200 rounds');
    expect(await revision()).toBe(settled);
    // The authoritative list survives reconnection; an unmounted disclosure
    // is presentation-local and may return collapsed, just as after reload.
    const restoredTodo = todo.getByRole('button');
    await expect(restoredTodo).toContainText(/1 in progress\s·\s1 pending/);
    if (await restoredTodo.getAttribute('aria-expanded') === 'false') await restoredTodo.click();
    await expect(todo.locator('li')).toHaveCount(2);

    // Rebuild the same loaded anchors and disclosure state on the new transport.
    await revealStatusPlacement();
    await expect.poll(placement).toEqual(beforeDisconnect);
    const beforeReload = await placement();
    await page.reload(); await connect();
    // Reload rebuilds from a bounded authoritative checkpoint; disclosure state is presentation-local.
    await expect(todo.getByRole('button', { expanded: false })).toContainText(/1 in progress\s·\s1 pending/);
    // Cold attach reconstructs exactly the placement under the same explicit
    // transcript window and completed-Attempt disclosure conditions.
    await revealStatusPlacement();
    await expect(page.getByRole('note', { name: 'Agent Status', includeHidden: true })).toHaveCount(beforeReload.length);
    expect(await placement()).toEqual(beforeReload);
    await expect(goal).toContainText('Verify the composer docks end to end');
    expect(await revision()).toBe(settled);
    await expect(queue).toHaveCount(0);
    await aligned([todo, goal]);
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(page.locator('[data-harness-frame]')).toHaveAttribute('data-sidebar-collapsed', 'true');
    await aligned([todo, goal]);
    await expect(goal.getByRole('button', { name: 'Resume goal' })).toBeVisible();
    await page.screenshot({ path: 'test-results/composer-mobile.png', fullPage: true });
    // Historical typed contribution data comes from this actual request, not
    // from the now-edited live Goal/Todo dock.
    await page.setViewportSize({ width: 1440, height: 1000 });
    await page.getByRole('tab', { name: 'Trajectory', exact: true }).click();
    const trajectory = page.getByRole('region', { name: 'Trajectory', exact: true });
    const history = (await checkpoint()).checkpoint.snapshot.trace.records;
    const request = history.find((row: any) => row.request?.context_additions.some((context: any) => context.context_kind === 'agent_status'));
    expect(request).toBeTruthy();
    if (!request?.request) throw new Error('Native Trace lacks the historical Agent Status request.');
    const requestModel = request.request.model;
    expect(typeof requestModel).toBe('string');
    if (typeof requestModel !== 'string') throw new Error('Native fixture request model is deferred.');
    await trajectory.getByLabel('Search trajectory').fill(requestModel);
    await trajectory.locator(`[data-request-owner="${request.id}"]`).click();
    const inspector = trajectory.getByRole('complementary', { name: 'Event details' });
    await inspector.getByRole('tab', { name: 'Options', exact: true }).click();
    await expect(inspector).toContainText(requestModel);
    await expect(inspector.getByRole('tabpanel')).toContainText(JSON.stringify(requestModel));
    await expect.poll(() => wire.responses.filter(row => row.method === 'session/traceHistoryDetail').length).toBeGreaterThan(0);
    const read = wire.responses.filter(row => row.method === 'session/traceHistoryDetail').at(-1)!;
    const reqParams = wire.requests.filter(row => row.method === 'session/traceHistoryDetail').at(-1)!.params;
    const detail = (await wire.traceDetail({ session_id: reqParams.session_id, node_id: reqParams.node_id }, read.result.page)).request!;
    const status = detail.contributions.find((entry: any) => entry.producer.Native === 'agent_status');
    if (!status?.presentation?.AgentStatus) throw new Error('Native request detail lacks its typed Agent Status contribution.');
    expect(status.presentation.AgentStatus.status_message_id).toBe(status.message_id);
    expect(status.presentation.AgentStatus.sections.length).toBeGreaterThan(0);
    expect(status.presentation.AgentStatus.opportunities.fresh_inbound ?? status.presentation.AgentStatus.opportunities.post_tool_batch).toBeTruthy();
    await page.screenshot({ path: '/tmp/rustx-383-accepted-contributions.png' });
    await expect(page.locator('vite-error-overlay')).toHaveCount(0);
    expect(errors).toEqual([]); passed = true;
  } catch (error) { console.error(fixture.diagnostics(), await page.locator('.notice').allTextContents()); throw error; }
  finally { await page.close(); await fixture.stop(passed); }
});
