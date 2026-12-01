import { test, expect } from '@playwright/test';
import { startDogfood } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';
import { choose, connectRemote, openEmptySession } from './shell-actions';
import { wireProbe } from './wire-probe';

for (const [width, zh] of [[1440, false], [390, true]] as const) {
  test(`DSH Session list actions and native delete confirmation ${width}`, async ({ page, context }) => {
    const fixture = await startDogfood('web_sidebar_actions'), wire = await wireProbe(page);
    let passed = false;
    const errors: string[] = [];
    page.on('pageerror', error => errors.push(error.message));
    page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
    const showSidebar = async () => { const expand = page.getByRole('button', { name: zh ? '主页' : 'Home', exact: true }); if (await expand.isVisible()) await expand.click(); };
    const dismissSidebar = async () => { const close = page.getByRole('button', { name: zh ? '关闭导航' : 'Close navigation', exact: true }); if (await close.isVisible()) await close.click({ position: { x: width - 56 - 20, y: 400 } }); };
    const actions = async (id: string) => { await showSidebar(); await page.locator(`button[data-session-id="${id}"]`).hover(); await page.locator(`button[data-session-actions="${id}"]`).click(); };
    const message = page.getByRole('textbox', { name: zh ? '消息' : 'Message', exact: true });
    const send = async (text: string) => { await dismissSidebar(); await message.fill(text); await page.getByRole('button', { name: zh ? '发送' : 'Send', exact: true }).click(); };
    const selected = () => page.locator('button[data-session-id][aria-current=page]').getAttribute('data-session-id');
    const retry = page.getByRole('button', { name: zh ? '重新生成' : 'Regenerate', exact: true }).last();
    try {
      await context.grantPermissions(['clipboard-read', 'clipboard-write']);
      await page.setViewportSize({ width, height: width === 390 ? 844 : 1000 }); await page.emulateMedia({ reducedMotion: 'reduce' });
      await page.addInitScript(zh => localStorage.setItem('rustx-appearance-v1', zh ? 'dark' : 'light'), zh);
      await routeWorkspaceHost(page, fixture); await page.goto('/'); await expect(page).toHaveTitle(/rustX/);
      await connectRemote(page, fixture.endpoint, fixture.token); await openEmptySession(page, fixture, 'Workspace A');
      const source = (await selected())!;
      if (zh) {
        await page.getByRole('button', { name: 'Settings', exact: true }).click();
        await choose(page.getByRole('region', { name: 'Settings', exact: true }), 'Language', '中文');
        await page.getByRole('button', { name: '主页' }).click();
      }
      await send('Sidebar source'); await expect(page.getByText('Completed sidebar answer.', { exact: true })).toBeVisible();
      // Observe the client's admitted settlement instead of competing with its
      // bounded read pipeline by injecting another checkpoint on the socket.
      await expect(retry).toBeEnabled();
      await actions(source);
      expect(await page.getByRole('menuitem').allTextContents()).toEqual(zh ? ['置顶会话', '重命名', '分叉会话', '删除会话', '复制 Session ID'] : ['Pin session', 'Rename', 'Fork session', 'Delete Session', 'Copy Session ID']);
      await page.screenshot({ path: `/tmp/rustx-session-menu-${width}.png` });
      await page.getByRole('menuitem', { name: zh ? '置顶会话' : 'Pin session', exact: true }).click();
      await actions(source); await page.getByRole('menuitem', { name: zh ? '复制 Session ID' : 'Copy Session ID', exact: true }).click();
      await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(source);
      await expect(page.locator('[data-toast]')).toContainText(zh ? 'Session ID 已复制' : 'Session ID copied');
      await actions(source); await page.getByRole('menuitem', { name: zh ? '重命名' : 'Rename', exact: true }).click();
      const rename = page.getByRole('dialog', { name: zh ? '重命名会话' : 'Rename session', exact: true });
      const input = rename.getByRole('textbox', { name: zh ? '会话名称' : 'Session name', exact: true });
      await expect(input).toHaveValue('New session');
      await expect(input).toBeFocused(); expect(await input.evaluate((el: HTMLInputElement) => [el.selectionStart, el.selectionEnd])).toEqual([0, 'New session'.length]);
      await page.screenshot({ path: `/tmp/rustx-session-rename-${width}.png` });
      await rename.getByRole('button', { name: zh ? '取消' : 'Cancel', exact: true }).click();
      await expect(page.locator(`button[data-session-id="${source}"]`)).toBeFocused();
      if (width === 1440) await page.locator(`button[data-session-id="${source}"]`).dblclick();
      else { await actions(source); await page.getByRole('menuitem', { name: '重命名', exact: true }).click(); }
      await expect(input).toBeFocused();
      await input.fill('Renamed source'); await input.press('Enter'); await expect(rename).toHaveCount(0);
      await expect(page.locator(`button[data-session-id="${source}"]`)).toContainText('Renamed source');
      await page.locator(`button[data-session-id="${source}"]`).hover();
      await page.getByRole('treeitem').filter({ has: page.locator(`button[data-session-id="${source}"]`) }).getByRole('button', { name: zh ? '删除会话' : 'Delete Session', exact: true }).click();
      const deletion = page.getByRole('dialog', { name: zh ? '删除此会话？' : 'Delete this session?', exact: true });
      await expect(deletion).toContainText('Renamed source'); await expect(deletion).toContainText(zh ? '无法恢复' : 'cannot be undone');
      await expect(deletion.getByRole('button', { name: zh ? '删除' : 'Delete', exact: true })).toBeEnabled();
      await page.screenshot({ path: `/tmp/rustx-session-delete-${width}.png` });
      await deletion.getByRole('button', { name: zh ? '取消' : 'Cancel', exact: true }).click();
      await expect(page.locator(`button[data-session-id="${source}"]`)).toBeFocused();
      expect(wire.requests.filter(row => row.method === 'session/delete')).toHaveLength(0);
      await send('Keep source running'); await fixture.gate('sidebar-source-running');
      const before = wire.requests.length;
      wire.holdNext('thread/fork');
      await actions(source); await page.getByRole('menuitem', { name: zh ? '分叉会话' : 'Fork session', exact: true }).click();
      await expect(page.getByRole('dialog')).toHaveCount(0);
      await expect.poll(wire.held).toBe(1);
      const sourceRow = page.getByRole('treeitem').filter({ has: page.locator(`button[data-session-id="${source}"]`) });
      await expect(sourceRow).toHaveAttribute('aria-busy', 'true');
      await expect(sourceRow).toContainText(zh ? '正在分叉会话…' : 'Forking conversation…');
      await actions(source);
      await expect(page.getByRole('menuitem', { name: zh ? '分叉会话' : 'Fork session', exact: true })).toBeDisabled();
      await page.keyboard.press('Escape');
      await page.screenshot({ path: `/tmp/rustx-sidebar-fork-pending-${width}.png` });
      wire.releaseHeld();
      await expect.poll(() => wire.responses.filter(row => row.method === 'thread/fork').length).toBe(1);
      const child = wire.responses.find(row => row.method === 'thread/fork')!.result.session.id;
      await expect(page.locator(`button[data-session-id="${child}"]`)).toContainText('Renamed source (1)');
      await expect(sourceRow).not.toHaveAttribute('aria-busy', 'true');
      expect(await selected()).toBe(source);
      await expect(page.getByRole('dialog')).toHaveCount(0);
      await dismissSidebar();
      await expect(page.getByRole('button', { name: zh ? '停止' : 'Stop', exact: true })).toBeEnabled();
      expect(wire.requests.slice(before).filter(row => ['turn/interrupt', 'session/switchNode', 'session/unload'].includes(row.method))).toEqual([]);
      expect(wire.requests.slice(before).filter(row => row.method === 'thread/resume')).toEqual([]);
      await showSidebar(); await page.locator(`button[data-session-id="${child}"]`).click();
      await expect(page.getByText('Completed sidebar answer.', { exact: true })).toBeVisible();
      await expect(page.getByText('Unfinished source output.', { exact: true })).toHaveCount(0);
      if (width === 390) await expect(page.locator('[data-harness-frame]')).not.toHaveAttribute('data-sidebar-overlay');
      // Cold history can show the inherited answer before the live composer
      // takes its seat. Wait for the attached Fork's native response controls.
      await expect(retry).toBeEnabled();
      try {
        await send('Fork follow-up'); await expect(page.getByText('Fork kept the completed answer.', { exact: true })).toBeVisible({ timeout: 15_000 });
      } catch (error) {
        // Failure-path wire facts: was the follow-up sent to the forked session,
        // did the provider answer, and did any observation deliver its row.
        const summarize = (row: any) => JSON.stringify({ id: row.id, method: row.method, session: row.params?.session_id ?? row.params?.target?.session_id, agent: row.params?.agent_id });
        console.error('[sidebar-fork] selected:', await selected());
        console.error('[sidebar-fork] requests:', wire.requests.map(summarize).join('\n'));
        console.error('[sidebar-fork] observe-responses:', wire.responses.filter(row => row.method === 'agent/observe' || row.method === 'session/checkpoint').map(row => JSON.stringify({ id: row.id, method: row.method, entries: row.result?.checkpoint?.snapshot?.transcript?.entries?.map((e: any) => e.cursor) ?? row.result?.snapshot?.transcript?.entries?.map((e: any) => e.cursor), events: (row.result?.events ?? []).map((record: any) => ({ cursor: record.cursor, type: record.event?.type })) })).join('\n'));
        console.error('[sidebar-fork] notifications:', JSON.stringify(wire.notifications.map(row => row.method).reduce((counts: Record<string, number>, method: string) => ({ ...counts, [method]: (counts[method] ?? 0) + 1 }), {})));
        // Composer outcome discriminates a stalled send (pending/busy), a
        // silently refused send (unsent/rejected) and an uncertain one.
        console.error('[sidebar-fork] composer:', await page.locator('[data-composer-card]').evaluate(card => JSON.stringify({
          outcome: card.getAttribute('data-submission-outcome'), busy: card.getAttribute('aria-busy'),
          incarnation: card.getAttribute('data-editor-incarnation'), revision: card.getAttribute('data-editor-revision'),
        })).catch(error => `unavailable: ${error}`));
        console.error('[sidebar-fork] draft:', await message.inputValue().catch(() => 'unavailable'));
        console.error('[sidebar-fork] toasts:', await page.locator('[data-toast]').allTextContents().catch(() => ['unavailable']));
        console.error('[sidebar-fork] page-errors:', JSON.stringify(errors));
        throw error;
      }

      await expect(retry).toBeEnabled();
      await actions(child); await page.getByRole('menuitem', { name: zh ? '删除会话' : 'Delete Session', exact: true }).click();
      await expect(deletion).toBeVisible(); await deletion.getByRole('button', { name: zh ? '删除' : 'Delete', exact: true }).click(); await expect(deletion).toHaveCount(0);
      await showSidebar(); await expect(page.locator(`button[data-session-id="${child}"]`)).toHaveCount(0);
      await page.locator(`button[data-session-id="${source}"]`).click(); await dismissSidebar();
      await expect(page.getByRole('button', { name: zh ? '停止' : 'Stop', exact: true })).toBeEnabled();
      await page.getByRole('button', { name: zh ? '停止' : 'Stop', exact: true }).click();
      await expect.poll(async () => (await wire.read('session/checkpoint', await wire.attachedTarget(source))).checkpoint.snapshot.attempt?.phase)
        .toMatchObject({ type: 'settled', outcome: { type: 'cancelled' } });
      await fixture.release('sidebar-source-running');
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      await expect(page.locator('vite-error-overlay')).toHaveCount(0); expect(errors).toEqual([]); passed = true;
    } finally { await page.close(); await fixture.stop(passed); }
  });
}
