import { expect, test } from '@playwright/test';
import { captureEvidence } from './screenshot';
import { connectRemote, openEmptySession } from './shell-actions';
import { startDogfood } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';

test('native interrupt and wait capture one activation; the same Agent resumes with canonical history', async ({ page }) => {
  const fixture = await startDogfood('web_agent_continuation');
  let passed = false;
  const errors: string[] = [];
  const answers: unknown[] = [];
  const requests = new Map<string | number, string>();
  const settlements: { method: string; result: Record<string, unknown> }[] = [];
  let capturedInitialSettlements!: () => void;
  const initialSettlements = new Promise<void>(resolve => { capturedInitialSettlements = resolve; });
  let capturedResume!: () => void;
  const resumeAcknowledged = new Promise<void>(resolve => { capturedResume = resolve; });
  page.on('pageerror', error => errors.push(error.message));
  page.on('websocket', socket => {
    socket.on('framesent', frame => {
      const request = JSON.parse(String(frame.payload));
      if (request.method === 'agent/answer') answers.push(request.params);
      if (request.method === 'agent/wait' || request.method === 'agent/interrupt' || request.method === 'agent/sendMessage') requests.set(request.id, request.method);
    });
    socket.on('framereceived', frame => {
      const response = JSON.parse(String(frame.payload));
      const method = requests.get(response.id);
      if (method === 'agent/sendMessage' && response.result?.type === 'agent_message') { capturedResume(); return; }
      if (method && response.result) { settlements.push({ method, result: response.result }); if (settlements.length === 2) capturedInitialSettlements(); }
    });
  });
  try {
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openEmptySession(page, fixture, 'Workspace A');
    await page.getByLabel('Message', { exact: true }).fill('WEB_AGENT_PARENT: delegate review');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await Promise.all([fixture.gate('agent-initial-0'), fixture.gate('agent-initial-1')]);
    const recorded = (await fixture.control('requests')).requests;
    const parentIndex = [1, 2].find(index => JSON.stringify(recorded[index]).includes('WEB_AGENT_PARENT'))!;
    expect(parentIndex).toBeDefined();
    const parentGate = `agent-initial-${parentIndex - 1}`;
    const childGate = `agent-initial-${2 - parentIndex}`;
    const parentTitle = await page.locator('#session-title').innerText();
    const script = page.locator('[data-tool-call-id="web-agent-create"]');
    const card = script.locator('[data-code-mode-child] [data-activity-domain="agent"]');
    const expandReceipt = async () => {
      for (const toggle of [
        page.locator('[data-turn-process][aria-expanded]:visible').last(),
        page.locator('[data-step-process]:visible').filter({ has: script }).last().locator(':scope > button'),
      ]) {
        if (await toggle.isVisible() && await toggle.getAttribute('aria-expanded') === 'false') await toggle.click();
      }
      for (const toggle of [
        script.getByRole('button', { name: /Code Mode/ }).first(),
        card.getByRole('button', { name: /Create Agent/ }).first(),
      ]) {
        await expect(toggle).toBeVisible();
        if (await toggle.getAttribute('aria-expanded') === 'false') await toggle.click();
      }
    };
    await expect(script).toBeAttached();
    await expandReceipt();
    await expect(card.getByRole('button', { name: /View report for reviewer_1 · a1/ })).toBeVisible();
    await script.getByRole('button', { name: 'Source code', exact: true }).click();
    await expect(script).not.toContainText('native_receipts');
    await expect(script.locator('pre').last()).toContainText('42');
    await captureEvidence(script, 'code-mode-dispatch');
    await card.getByRole('button', { name: 'reviewer_1', exact: true }).click();
    const agent = page.locator('[data-agent-id]');
    await expect(agent).toHaveCount(1);
    await expect(agent).toHaveAttribute('data-agent-state', 'active');
    const agentId = await agent.getAttribute('data-agent-id');
    const first = await agent.getAttribute('data-activation-id');
    await page.getByRole('button', { name: 'Transcript', exact: true }).click();
    const parentTrigger = agent.getByRole('button', { name: /^Turn started by Parent agent/ }).first();
    await expect(parentTrigger).toHaveAttribute('aria-expanded', 'false');
    await parentTrigger.click();
    await expect(agent.getByText('WEB_AGENT_CHILD: review the workspace', { exact: true })).toBeVisible();
    const delegatedTask = agent.getByRole('article', { name: 'Message from parent agent', exact: true }).filter({ hasText: 'WEB_AGENT_CHILD: review the workspace' });
    await expect(delegatedTask).toBeVisible();
    const trigger = delegatedTask.locator('[data-inbound-source="agent"]');
    await expect(trigger).toContainText('Parent agent');
    await expect(trigger).toHaveAttribute('data-inbound-trigger', /continuation|actionable|information/);
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    await delegatedTask.hover();
    await delegatedTask.getByRole('button', { name: 'Copy', exact: true }).click();
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe('WEB_AGENT_CHILD: review the workspace');
    await expect(agent.getByRole('button', { name: 'Model and thinking effort', exact: true })).toHaveCount(0);
    await page.getByRole('button', { name: 'Wait for activation', exact: true }).click();
    await agent.getByRole('button', { name: 'Stop', exact: true }).click();
    await expect(agent).toHaveAttribute('data-agent-state', 'inactive');
    await expect(agent.getByRole('status').filter({ hasText: /^cancelled$/ })).toBeVisible();
    await initialSettlements;
    expect(settlements.filter(row => row.result.activation_id === first)).toHaveLength(2);
    expect(settlements).toEqual(expect.arrayContaining([
      { method: 'agent/wait', result: expect.objectContaining({ type: 'agent_wait', agent_id: agentId, activation_id: first, outcome: 'cancelled' }) },
      { method: 'agent/interrupt', result: expect.objectContaining({ type: 'agent_interruption_accepted', agent_id: agentId, activation_id: first }) },
    ]));
    expect(settlements.find(row => row.method === 'agent/interrupt')!.result).not.toHaveProperty('outcome');
    await expect(agent.getByRole('alert')).toHaveCount(0);
    await fixture.release(childGate);
    await agent.getByRole('textbox', { name: 'Message Agent WEB_AGENT_CHILD: review the workspace' }).fill('WEB_AGENT_RESUME: continue the same review');
    await agent.getByRole('button', { name: 'Send', exact: true }).click();
    await fixture.gate('agent-resumed');
    await resumeAcknowledged;
    await page.getByRole('button', { name: 'Transcript', exact: true }).click();
    const resumedTrigger = agent.getByRole('button', { name: /^Turn started by Parent agent/ }).nth(1);
    await expect(resumedTrigger).toHaveAttribute('aria-expanded', 'false');
    await resumedTrigger.click();
    await expect(agent.getByText('WEB_AGENT_RESUME: continue the same review', { exact: true })).toBeVisible();
    await expect(agent).toHaveAttribute('data-agent-id', agentId!);
    await expect(parentTrigger).toHaveAttribute('aria-expanded', 'true');
    await expect(delegatedTask).toHaveCount(1);
    await expect(trigger).toContainText('Parent agent');
    await expect(agent).toHaveAttribute('data-agent-state', 'active');
    const second = await agent.getAttribute('data-activation-id');
    expect(second).not.toBe(first);
    await page.getByRole('button', { name: 'Wait for activation', exact: true }).click();
    await fixture.release('agent-resumed');
    await expect(agent.getByRole('status').filter({ hasText: /^succeeded$/ })).toBeVisible();
    await expect(agent.getByText('Resumed canonical child report.', { exact: true })).toBeVisible();
    await expect(agent).toHaveCount(1);
    await expect(agent.getByRole('alert')).toHaveCount(0);
    await page.getByRole('button', { name: parentTitle, exact: true }).click();
    await expect(script).toBeAttached();
    await expandReceipt();
    await expect(card.getByRole('button', { name: 'reviewer_1', exact: true })).toHaveCount(0);
    const reportLink = card.getByRole('button', { name: 'View report for reviewer_1 · a1' });
    await reportLink.press('Enter');
    const report = page.getByRole('dialog', { name: 'View report for reviewer_1 · a1' });
    await expect(report.getByText('cancelled', { exact: true })).toBeVisible();
    await expect(report).toContainText('was cancelled');
    await expect(report).not.toContainText('Resumed canonical child report.');
    expect(answers).toEqual([expect.objectContaining({ agent_id: agentId, activation_id: first })]);
    await captureEvidence(report, 'first-activation-report');
    await page.keyboard.press('Escape');
    await expect(reportLink).toBeFocused();
    await fixture.release(parentGate);
    await expect(page.getByText('Parent received the resumed child report.', { exact: true })).toBeVisible();
    await page.getByRole('tab', { name: 'Trajectory', exact: true }).click();
    const trajectory = page.getByRole('region', { name: 'Trajectory', exact: true });
    const activations = trajectory.locator('[data-display-type="RecordRow"][data-kind="subagent"]');
    await expect(activations).toHaveCount(0);
    await expect(trajectory.locator('[data-timeline-span="subagent"]')).toHaveCount(0);
    const call = trajectory.locator('[data-kind="tool"]').filter({ hasText: /code ?mode/i }).first();
    await expect(call).toBeVisible();
    await expect(trajectory.locator('[data-kind="context"]').first()).toBeVisible();
    const inspector = trajectory.getByRole('complementary', { name: 'Event details' });
    expect(agentId).toBeTruthy();
    await call.click();
    await expect(call).toHaveAttribute('aria-selected', 'true');
    await inspector.getByRole('tab', { name: 'Result', exact: true }).click();
    const result = inspector.getByRole('tabpanel');
    await expect(result).toContainText('42');
    await expect(result).not.toContainText(agentId!);
    await page.screenshot({ path: '/tmp/rustx-agent-native-trajectory.png' });
    expect(errors).toEqual([]);
    passed = true;
  } catch (error) { console.error(fixture.diagnostics()); throw error; }
  finally { await page.close(); await fixture.stop(passed); }
});
