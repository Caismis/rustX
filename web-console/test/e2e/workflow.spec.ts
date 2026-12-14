import { connectRemote } from './shell-actions';
import { createBoundSession, openExistingSession, returnHome, openResourceModule, openWorkspaceSettings } from './shell-actions';
import { expect, test } from '@playwright/test';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';
import { wireProbe } from './wire-probe';
import { METHOD_POLICY, type MethodName } from '../../../protocol/app-server/method-policy';

test('native Workflow Agent child composes with Chat, Trace, reload and resource inventory', async ({ page }) => {
  // The 16 MiB authored workflow must finish native attachment inside the
  // session-open path; slower workers can sit on that hand-off for ~60s on top
  // of the gated child turns, so this spec needs a wider budget than 120s.
  test.setTimeout(180_000);
  const fixture = await startDogfood('web_workflow_observation'); let passed = false;
  const wire = await wireProbe(page);
  let session: string | undefined;
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  const workflowPath = join(fixture.workspaceA, '.agents/workflows/review_pr.yaml');
  const agentPath = join(fixture.workspaceA, '.agents/agents/reviewer.toml');
  const original = readFileSync(workflowPath, 'utf8');
  const prefix = `${original}\n#`;
  const workflow = prefix + 'x'.repeat(16_777_216 - Buffer.byteLength(prefix));
  writeFileSync(workflowPath, workflow);
  const agent = readFileSync(agentPath, 'utf8');
  const connect = async () => {
    await connectRemote(page, fixture.endpoint, fixture.token);
    await expect(page.getByLabel('Access token')).toBeHidden();
    // Transport initialization precedes restoration of the selected Session.
    // Large authored inputs must finish native attachment before replay checks.
    if (session) await wire.attachedTarget(session);
  };
  try {
    const initialSession = await createBoundSession(fixture);
    await routeWorkspaceHost(page, fixture); await page.goto('/'); await connect();
    await openExistingSession(page, initialSession);
    session = initialSession;
    await page.getByLabel('Message', { exact: true }).fill('workflow conformance request');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await fixture.gate('workflow-child-admitted');
    // Workflow-owned one-shot children open from their own node, with read-only
    // Chat and Trace rather than continuable Agent controls.
    const child = page.locator('[data-workflow-activation-id]');
    const run = page.locator('[data-workflow-run-id]');
    // Chat restores request notices independently of the Workflow header.
    // Chat hides the initial system prompt (Harness hidden rows), so no late
    // row insertion can move the node under the pointer.
    const openChild = async () => {
      await run.getByRole('button', { name: 'View review', exact: true }).click();
    };
    await expect(child).toHaveCount(1); await expect(run).toHaveCount(1);
    const childId = await child.getAttribute('data-workflow-activation-id');
    const runId = await run.getAttribute('data-workflow-run-id');
    await expect(run).toContainText('review_pr');
    await expect(run.getByRole('button', { name: 'View review', exact: true })).toContainText('One-shot subagent · Read-only');
    const catalog = page.getByRole('button', { name: 'Subagents', exact: true });
    await expect(catalog).toHaveText('1 subagents');
    await catalog.click();
    await expect(page.getByRole('treeitem', { name: /review/ })).toHaveCount(1);
    await expect(page.getByText('Workflow · review_pr · Read-only')).toBeVisible();
    await page.getByRole('treeitem', { name: /review/ }).press('Escape');
    const parentTitle = await page.locator('#session-title').innerText();
    const attached = await wire.attachedTarget(session);
    const checkpointBefore = (await wire.read('session/checkpoint', attached)).checkpoint;
    expect(checkpointBefore.snapshot.workflows?.runs).toHaveLength(1);
    const providerBefore = (await fixture.control('requests')).requests.length;
    expect(providerBefore).toBe(2);
    const requestStart = wire.requests.length;
    await run.getByRole('button', { name: 'View run graph', exact: true }).click();
    const canvas = page.getByRole('dialog');
    const graphReview = canvas.getByRole('group', { name: /^Agent node review(?:,|$)/ });
    await graphReview.click();
    // Opening and selecting headers reads no original I/O bodies.
    expect(wire.requests.slice(requestStart).filter(request => request.method === 'session/traceValueRead' || request.method === 'conversation/checkpointValueRead')).toHaveLength(0);
    await canvas.getByRole('tab', { name: 'Input', exact: true }).click();
    await expect(canvas.getByRole('tabpanel')).toContainText('workflow conformance request');
    await canvas.getByRole('tab', { name: 'Output', exact: true }).click();
    await expect(canvas.getByRole('tabpanel')).toContainText('Output not recorded');
    const checkpointAfter = (await wire.read('session/checkpoint', attached)).checkpoint;
    expect(checkpointAfter.read_cut.through).toBe(checkpointBefore.read_cut.through);
    expect(checkpointAfter.snapshot.workflows).toEqual(checkpointBefore.snapshot.workflows);
    expect((await fixture.control('requests')).requests.length).toBe(providerBefore);
    expect(wire.requests.slice(requestStart).filter(request => METHOD_POLICY[request.method as MethodName]?.effect === 'side_effecting')).toEqual([]);
    await canvas.getByRole('tab', { name: 'Summary', exact: true }).click();
    await canvas.getByRole('button', { name: 'Open subagent conversation', exact: true }).click();
    await expect(canvas).toBeHidden();
    const childView = page.locator('[data-agent-id][data-view="chat"]:visible');
    await expect(childView).toHaveCount(1);
    await expect(childView).toContainText('Review the request and commit the result.');
    await expect(childView.getByRole('textbox')).toHaveCount(0);
    await expect(childView.locator('[data-composer-card]')).toHaveCount(0);
    await expect(page.locator('#subagent-header-actions').getByRole('button')).toHaveCount(1);
    await expect(page.getByRole('button', { name: 'Close Child view', exact: true })).toBeVisible();
    await page.screenshot({ path: '/tmp/rustx-workflow-child-chat.png' });
    await page.getByRole('tab', { name: 'Trajectory', exact: true }).click();
    const childTrace = page.locator('[data-agent-id][data-view="trajectory"]:visible');
    await expect(childTrace.locator('[data-display-type="RecordRow"]')).not.toHaveCount(0);
    await expect(childTrace).not.toContainText('UnknownAgent');
    await page.screenshot({ path: '/tmp/rustx-workflow-child-trace.png' });
    await page.getByRole('button', { name: parentTitle, exact: true }).click();
    await page.getByRole('tab', { name: 'Chat', exact: true }).click();
    await expect(catalog).toHaveText('1 subagents');
    await expect(run.getByRole('button', { name: 'View review', exact: true })).toBeVisible();
    await page.screenshot({ path: test.info().outputPath('native-workflow-subagent.png') });
    await page.reload(); await connect();
    await expect(child).toHaveAttribute('data-workflow-activation-id', childId!);
    await expect(run).toHaveAttribute('data-workflow-run-id', runId!);
    await page.getByRole('tab', { name: 'Trajectory', exact: true }).click();
    const trajectory = page.getByRole('region', { name: 'Trajectory', exact: true });
    await trajectory.getByLabel('Search trajectory').fill('workflow');
    await expect(trajectory.locator('[data-display-type="RecordRow"][data-kind="workflow"]')).toHaveCount(1);
    await trajectory.locator('[data-display-type="RecordRow"][data-kind="workflow"]').getByText(/^review_pr/).click();
    const inspector = trajectory.getByRole('complementary', { name: 'Event details' });
    await inspector.getByRole('tab', { name: 'Timing', exact: true }).click();
    await expect(inspector).toContainText('Not available');
    await page.getByRole('tab', { name: 'Chat', exact: true }).click();
    await openChild();
    await expect(childView).toContainText('One-shot subagent record');
    await page.getByRole('tab', { name: 'Trajectory', exact: true }).click();
    await fixture.release('workflow-child-admitted');
    await fixture.gate('workflow-child-read');
    const readRow = childTrace.locator('[data-display-type="RecordRow"][data-kind="tool"]').filter({ hasText: 'read' });
    await expect(readRow).toHaveCount(1);
    await readRow.click();
    const childDetails = childTrace.getByRole('complementary', { name: 'Event details' });
    await childDetails.getByRole('tab', { name: 'Result', exact: true }).click();
    await expect(childDetails).toContainText('Workflow-only reviewer');
    const inspectedNode = await childDetails.elementHandle();
    await fixture.release('workflow-child-read');
    await expect(page.locator('#subagent-header-actions').getByRole('status')).toContainText('Completed', { timeout: 15_000 });
    await expect(childDetails).toContainText('Workflow-only reviewer');
    expect(await childDetails.evaluate((node, previous) => node === previous, inspectedNode)).toBe(true);
    await expect(childTrace).toContainText('One-shot subagent record');
    await page.screenshot({ path: '/tmp/rustx-workflow-child-completed.png' });
    await page.getByRole('button', { name: parentTitle, exact: true }).click();
    await returnHome(page); await page.getByRole('tab', { name: 'Chat', exact: true }).click();
    await expect(page.getByText('workflow conformance complete', { exact: true })).toBeVisible();
    await expect(run).toContainText('completed');
    await run.getByRole('button', { name: 'View run graph', exact: true }).click();
    await canvas.getByRole('group', { name: /^Agent node review(?:,|$)/ }).click();
    await canvas.getByRole('tab', { name: 'Output', exact: true }).click();
    await expect(canvas.getByRole('tabpanel')).toContainText('native workflow child committed');
    await page.keyboard.press('Escape');
    await expect(canvas).toBeHidden();
    await expect(catalog).toHaveText('1 subagents');
    await run.getByRole('button').first().click();
    await openChild();
    await expect(childView).toContainText('One-shot subagent record');
    await expect(childView.getByRole('textbox')).toHaveCount(0);
    await page.getByRole('button', { name: 'Close Child view', exact: true }).click();
    await openChild();
    await expect(childView).toContainText('One-shot subagent record');
    await page.getByRole('button', { name: parentTitle, exact: true }).click();
    await page.reload(); await connect();
    await run.getByRole('button').first().click();
    await openChild();
    await expect(childView).toContainText('One-shot subagent record');
    await page.getByRole('button', { name: parentTitle, exact: true }).click();
    await page.getByRole('button', { name: 'Settings', exact: true }).click();
        await returnHome(page);
    await openWorkspaceSettings(page, 'Workspace A');
    const agents=await openResourceModule(page,'subagents','Workspace A');
    await expect(agents.getByRole('listitem',{name:'reviewer',exact:true})).toBeVisible();
    await page.getByRole('navigation',{name:'Primary navigation'}).getByRole('button',{name:'Workflows',exact:true}).click();
    await expect(page.getByRole('listitem').filter({ has: page.getByRole('button', { name: 'review_pr', exact: true }) })).toBeVisible({ timeout: 15_000 });
    const skills=await openResourceModule(page,'skills','Workspace A');
    await expect(skills.getByRole('listitem',{name:'acceptance',exact:true})).toBeVisible();
    expect(readFileSync(workflowPath, 'utf8')).toBe(workflow);
    expect(readFileSync(agentPath, 'utf8')).toBe(agent);
    expect((await fixture.control('requests')).requests).toHaveLength(4);
    expect(wire.requests.filter(request => request.method === 'agent/sendMessage' || request.method === 'agent/interrupt' || request.method === 'agent/wait')).toHaveLength(0);
    expect(errors).toEqual([]); passed = true;
  } catch (error) { console.error(fixture.diagnostics()); throw error; }
  finally { await stopDogfoodPage(page, fixture, passed); }
});
