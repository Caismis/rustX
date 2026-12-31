import { expect, test } from '@playwright/test';
import * as fc from 'fast-check';
import { existsSync, readFileSync } from 'node:fs';
import { observationCheckpoint } from '../../../protocol/app-server/projection';
import { propertyRuns } from '../../../protocol/app-server/test-support/property-runs';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { connectRemote, createBoundSession, enableWorkspaceCustomization, openExistingSession, openSettingsPage, openWorkspaceSettings, savePage } from './shell-actions';
import { wireProbe } from './wire-probe';
import { routeWorkspaceHost } from './workspace-host';

test('generated chat turns match native read cuts, reconstructed events and article order', async ({page}) => {
  const fixture = await startDogfood('web_chat_history');
  try {
    const wire = await wireProbe(page);
    const id = await createBoundSession(fixture);
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openExistingSession(page, id);
    const target = await wire.attachedTarget(id);
    const turns = await fc.sample(fc.record({width:fc.integer({min:820,max:1600}), label:fc.constantFrom('界', '🙂', 'draft')}), propertyRuns('C'));
    const expected: string[] = [];
    for (const [i, {width,label}] of turns.slice(0, 34).entries()) {
      await page.setViewportSize({width, height:900});
      const prompt = `History ${i} ${label}`;
      await page.getByRole('textbox', {name:'Message', exact:true}).fill(prompt);
      await page.getByRole('button', {name:'Send', exact:true}).press('Enter');
      expected.push(prompt, `Answer ${i}`);
      const articles = page.getByRole('article', {name:/^(Your message|Assistant response)$/});
      await expect(articles).toHaveCount(expected.length);
      await expect(articles).toContainText(expected);
      await expect(async () => {
        const {checkpoint} = await wire.read('session/checkpoint', target);
        const snapshot = wire.projection(target);
        if (!snapshot) throw Error('Waiting for the session subscription');
        expect(checkpoint.snapshot.attempt?.phase.type).toBe('settled');
        const reconstructed = observationCheckpoint(snapshot, checkpoint.cursor);
        expect(reconstructed?.read_cut).toEqual(checkpoint.read_cut);
        expect(snapshot.transcript.entries).toEqual(checkpoint.snapshot.transcript.entries);
        const {entries, next_cursor} = checkpoint.snapshot.transcript;
        const texts = (entries ?? []).flatMap(({item}) => item.type === 'message' && item.message.role !== 'tool'
          ? item.message.content.flatMap(block => block.type === 'text' ? [block.text] : []) : []);
        expect(texts.length).toBeGreaterThanOrEqual(2);
        expect(texts).toEqual(next_cursor == null ? expected : expected.slice(-texts.length));
      }).toPass({timeout:10000});
    }
  } finally { await stopDogfoodPage(page, fixture, false); }
});

test('confirmed workspace reset restores the inherited time preference on disk and after reload', async ({page}) => {
  const fixture = await startDogfood();
  try {
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openWorkspaceSettings(page, 'Workspace A');
    await openSettingsPage(page, 'Advanced');
    const settings = page.getByRole('region', {name:'Settings', exact:true});
    const follow = settings.getByRole('switch', {name:'Follow global settings'});
    const time = settings.getByRole('switch', {name:'Time contributor'});
    const path = `${fixture.workspaceA}/rustx.toml`;
    await enableWorkspaceCustomization(page);
    await expect(time).not.toBeChecked();
    await time.check();
    await savePage(settings);
    expect(readFileSync(path, 'utf8')).toContain('enabled = true');
    await follow.press('Space');
    await settings.getByRole('button', {name:'Clear workspace overrides'}).press('Enter');
    await expect(follow).toBeChecked();
    await expect(follow).toBeEnabled();
    await expect(time).not.toBeChecked();
    expect(existsSync(path) ? readFileSync(path, 'utf8') : '').not.toContain('enabled = true');
    await page.reload();
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openWorkspaceSettings(page, 'Workspace A');
    await openSettingsPage(page, 'Advanced');
    await expect(follow).toBeChecked();
    await expect(time).not.toBeChecked();
    await expect(time).toBeDisabled();
  } finally { await stopDogfoodPage(page, fixture, false); }
});

test('generated workbench widths retain keyboard access to the selected file', async ({page}) => {
  const origin = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}`;
  await page.goto(`${origin}/test/fixtures/workbench.html`);
  await page.getByRole('button', {name:'Open right sidebar'}).press('Enter');
  await page.getByRole('button', {name:/^Workspace files/}).press('Enter');
  await page.getByRole('button', {name:'docs', exact:true}).press('Enter');
  await page.getByRole('button', {name:'guide.md', exact:true}).press('Enter');
  const show = page.getByRole('button', {name:'Show workspace files', exact:true});
  for (const width of [390, ...await fc.sample(fc.integer({min:390,max:1600}), propertyRuns('C'))]) {
    await page.setViewportSize({width, height:900});
    await expect(page.getByRole('heading', {name:'Rendered document'})).toBeVisible();
    await expect(page.getByRole('tab', {name:/^guide.md/, selected:true})).toBeVisible();
    await show.press('Enter');
    const selected = page.getByRole('button', {name:'guide.md', exact:true});
    await expect(selected).toHaveAttribute('aria-current','page');
    await selected.press('Escape');
    await expect(show).toBeFocused();
  }
});
