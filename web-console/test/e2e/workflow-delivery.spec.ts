import { expect, test } from '@playwright/test';
import { readFileSync, writeFileSync, unlinkSync } from 'node:fs';
import { join } from 'node:path';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { wireProbe } from './wire-probe';
import { routeWorkspaceHost } from './workspace-host';
import { connectRemote, createBoundSession, openExistingSession, expectSettled } from './shell-actions';

test('Workflow present commits each snapshot before continuation and survives restart', async ({ page }, testInfo) => {
  const fixture = await startDogfood('web_workflow_conformance');
  let passed = false;
  try {
    const workflow = join(fixture.workspaceA, '.agents/workflows/review_pr.yaml');
    const source = join(fixture.workspaceA, 'report.txt');
    const present = (node: string) => `    ${node}:
      type: tool
      selector: {origin: builtin, name: present}
      arguments: {type: literal, value: {files: [{path: report.txt}]}}
      result: {type: text}`;
    writeFileSync(workflow, readFileSync(workflow, 'utf8')
      .replace('    review:', `${present('first')}\n${present('second')}\n    review:`)
      .replace('    to: review', '    to: first\n  - from: first\n    to: review')
      .replace('    to: decision', '    to: second\n  - from: second\n    to: decision'));
    writeFileSync(source, 'first snapshot');
    const wire = await wireProbe(page);
    const session = await createBoundSession(fixture);
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openExistingSession(page, session);
    const cards = page.locator('[data-delivery-card]');
    const download = async (index: number, expected: string) => {
      const ready = page.waitForEvent('download', { timeout: 15_000 });
      await cards.nth(index).getByRole('button', { name: 'Download report.txt', exact: true }).click();
      const path = testInfo.outputPath(`version-${index}.txt`);
      await (await ready).saveAs(path);
      expect(readFileSync(path, 'utf8')).toBe(expected);
    };
    await page.getByLabel('Message', { exact: true }).fill('workflow conformance request');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await fixture.gate('workflow-child-admitted');
    await expect(cards).toHaveCount(1);
    await expect(page.locator('[data-workflow-run-id], [data-delivery-card]')).toHaveCount(3);
    await expect(page.locator('[data-workflow-run-id]').last().locator('[data-workflow-node]')).toHaveCount(1);
    await expect(page.locator('[data-workflow-run-id]').last()).toContainText('review');
    writeFileSync(source, 'second snapshot');
    await download(0, 'first snapshot');
    await fixture.release('workflow-child-admitted');
    await expect(page.getByText('workflow conformance complete', { exact: true })).toBeVisible();
    await expectSettled(page, wire);
    await expect(cards).toHaveCount(2);
    unlinkSync(source);
    await fixture.restartApp();
    await page.reload();
    const before = wire.requests.length;
    await connectRemote(page, fixture.endpoint, fixture.token);
    await expect(cards).toHaveCount(2);
    const resumes = () => wire.requests.slice(before).filter(row => row.method === 'thread/resume');
    expect(resumes()).toHaveLength(0);
    await download(0, 'first snapshot');
    await download(1, 'second snapshot');
    expect(resumes()).toHaveLength(1);
    expect(wire.requests.slice(before).filter(row => ['session/submissionIntent', 'turn/start'].includes(row.method))).toEqual([]);
    passed = true;
  } finally { await stopDogfoodPage(page, fixture, passed); }
});
