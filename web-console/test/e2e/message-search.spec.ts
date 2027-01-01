import AxeBuilder from '@axe-core/playwright';
import { expect, test, type Page } from '@playwright/test';
import { AppServerClient } from '../../src/client/app-server';
import { RpcFailure } from '../../src/client/errors';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { connectRemote, openExistingSession } from './shell-actions';
import { routeWorkspaceHost } from './workspace-host';
import { wireProbe } from './wire-probe';

async function seed(fixture: Awaited<ReturnType<typeof startDogfood>>) {
  const client = new AppServerClient();
  client.setSessionAdmission(async (_id, current) => ({ current, validate: async () => current() }));
  async function create(cwd: string, name: string) {
    const { session } = await client.request({ method: 'thread/start', params: { settings: { cwd } } }, 'session_transition');
    await client.request({ method: 'session/name', params: { session_id: session.id, name } }, 'session');
    await client.attach(session.id, session.active_node);
    return session;
  }
  async function submit(id: string, text: string) {
    const attempt = () => client.getSnapshot().views[id]?.snapshot?.attempt;
    const previous = attempt()?.attempt_id;
    await client.send(id, text);
    await expect.poll(() => attempt()?.attempt_id !== previous && attempt()?.phase.type === 'settled', { timeout: 30_000 }).toBe(true);
    const target = client.target(id);
    await expect.poll(async () => {
      try {
        const { thread } = await client.request({ method: 'thread/read', params: { threadId: target.conversation_id } }, 'thread');
        return thread.status.type;
      } catch (error) {
        if (error instanceof RpcFailure && error.error.data?.kind === 'observation_unavailable') return undefined;
        throw error;
      }
    }).toBe('idle');
  }
  try {
    await client.connect(fixture.endpoint, fixture.token);
    const archive = await create(fixture.workspaceA, 'Archive');
    await submit(archive.id, '🌲青松档案 historicalcedar ' + 'Preserve these historical facts. '.repeat(512));
    await client.request({ method: 'context/compact', params: { target: client.target(archive.id), request_id: crypto.randomUUID() } }, 'context_compacted');
    const branch = await create(fixture.workspaceB, 'Branch notes');
    await submit(branch.id, 'inheritedquartz');
    await submit(branch.id, 'sidebranchcobalt');
    const cut = await client.request({ method: 'session/boundaries', params: { target: client.target(branch.id), offset: 0, limit: 32 } }, 'boundaries');
    const side = cut.boundaries.find(row => JSON.stringify(row.message).includes('sidebranchcobalt'));
    if (!side) throw new Error('Missing second user turn');
    const child = await client.request({ method: 'session/branch', params: {
      session_id: branch.id, node_id: branch.active_node, surface_revision: cut.surface_revision, boundary: side.locator, side: 'before',
    } }, 'session_transition');
    await expect.poll(async () => (await client.searchMessages({ query: 'inheritedquartz' })).hits[0]?.node_id, { timeout: 20_000 }).toBe(child.session.active_node);
    await client.switchNode(branch.id, child.session.active_node);
    await client.attach(branch.id, child.session.active_node);
    return { archive };
  } finally {
    await client.disconnect();
    client.dispose();
  }
}

async function findMessage(page: Page, query: string) {
  await page.keyboard.press('Control+k');
  const input = page.getByLabel('Search sessions and messages', { exact: true });
  await expect(input).toBeFocused();
  await input.fill(query);
  return page.locator('button[data-message-id]');
}

for (const theme of ['light', 'dark']) for (const width of [390, 1280]) {
  test(`sidebar reads compacted, inherited, inactive and tool messages ${theme} ${width}`, async ({ page }) => {
    const fixture = await startDogfood('web_message_search');
    let passed = false;
    const errors: string[] = [];
    page.on('pageerror', error => errors.push(error.message));
    try {
      const { archive } = await seed(fixture);
      const wire = await wireProbe(page);
      await page.setViewportSize({ width, height: 960 });
      await page.addInitScript(mode => localStorage.setItem('rustx-appearance-v1', mode), theme);
      await routeWorkspaceHost(page, fixture);
      await page.goto('/');
      await connectRemote(page, fixture.endpoint, fixture.token);
      await openExistingSession(page, archive.id);
      const draft = page.getByRole('textbox', { name: 'Message', exact: true });
      await draft.fill('Unsent draft');
      const inactive = await findMessage(page, 'sidebranchcobalt');
      await expect(inactive).toHaveCount(1);
      const audit = await new AxeBuilder({ page }).include('#home-sidebar')
        .withTags(['wcag2a', 'wcag2aa', 'wcag21aa', 'wcag22aa']).analyze();
      expect(audit.violations.map(v => [v.id, v.nodes.map(n => n.target)])).toEqual([]);
      await inactive.click();
      const preview = page.getByRole('dialog');
      await expect(preview).toContainText('sidebranchcobalt');
      await page.keyboard.press('Escape');
      await expect(preview).toHaveCount(0);
      await expect(page.getByLabel('Search sessions and messages', { exact: true })).toHaveValue('sidebranchcobalt');
      await page.keyboard.press('Escape');
      await expect(draft).toHaveValue('Unsent draft');
      const inherited = await findMessage(page, 'inheritedquartz');
      await expect(inherited).toHaveCount(1);
      await expect(inherited.locator('mark')).toHaveText('inheritedquartz');
      await inherited.click();
      await expect(page.locator('[data-chat-anchor-key][data-search-highlight]').filter({ hasText: 'inheritedquartz' }).first()).toBeInViewport();
      const tools = await findMessage(page, 'amberreceipt');
      const refresh = page.getByRole('group', { name: 'Session browser' }).getByRole('button', { name: 'Refresh', exact: true });
      await expect.poll(async () => {
        if (await refresh.isVisible()) await refresh.click();
        return page.getByText('No matching messages', { exact: true }).isVisible();
      }).toBe(true);
      await expect(tools).toHaveCount(0);
      await page.getByRole('checkbox', { name: 'Include tools', exact: true }).click();
      await expect(tools).toHaveCount(1);
      await tools.click();
      await expect(page.locator('[data-search-highlight] [data-tool-call-id="quartz-tool"]')).toBeInViewport();
      await expect(page.locator('[data-tool-call-id="quartz-tool"]')).toContainText('amberreceipt');
      const compressed = await findMessage(page, '青松档案');
      await expect(compressed.locator('mark').first()).toBeVisible();
      await compressed.click();
      await expect(page.locator('[data-chat-anchor-key][data-search-highlight]').filter({ hasText: 'historicalcedar' }).first()).toBeInViewport();
      await expect(draft).toHaveValue('Unsent draft');
      expect(wire.requests.filter(row => row.method === 'session/switchNode')).toEqual([]);
      expect(errors).toEqual([]);
      passed = true;
    } finally { await stopDogfoodPage(page, fixture, passed); }
  });
}
