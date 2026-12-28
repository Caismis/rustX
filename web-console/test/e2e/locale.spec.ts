const fixtureOrigin = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}`;
import { expect, test } from '@playwright/test';
import { choose } from './shell-actions';
import { expectStableScreenshot } from './screenshot';

test('Chinese General switches the resident UI without requests, keeps native identities and persists through reload', async ({ page }) => {
  await page.addInitScript(() => {
    if (sessionStorage.getItem('locale-test-seeded') !== 'yes') {
      localStorage.setItem('rustx-locale-v1', 'zh');
      sessionStorage.setItem('locale-test-seeded', 'yes');
    }
  });
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.clock.setFixedTime(new Date('2026-09-18T12:00:00Z'));
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.goto(`${fixtureOrigin}/test/fixtures/settings.html`);
  await expect(page.locator('html')).toHaveAttribute('lang', 'zh-CN');
  await expect(page.getByRole('textbox', { name: '消息', exact: true })).toBeVisible();
  await page.getByRole('button', { name: '设置', exact: true }).click();
  const dialog = page.getByRole('region', { name: '设置', exact: true });
  await dialog.getByRole('tab', { name: '通用设置' }).click();
  await expect(dialog.getByRole('heading', { name: '通用设置' })).toBeVisible();
  await expectStableScreenshot(page, 'locale-general-zh.png');
  const before = await page.evaluate(() => (window as unknown as { rustxNativeRequests(): unknown[] }).rustxNativeRequests());
  await choose(dialog, '语言', 'English');
  await expect(page.locator('html')).toHaveAttribute('lang', 'en');
  const english = page.getByRole('region', { name: 'Settings', exact: true });
  await expect(english.getByRole('heading', { name: 'General' })).toBeVisible();
  expect(await page.evaluate(() => (window as unknown as { rustxNativeRequests(): unknown[] }).rustxNativeRequests())).toEqual(before);
  await page.reload();
  await expect(page.locator('html')).toHaveAttribute('lang', 'en');
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  const settings = page.getByRole('region', { name: 'Settings', exact: true });
  await settings.getByRole('tab', { name: 'General' }).click();
  await choose(settings, 'Language', '中文');
  await page.getByRole('button', { name: '主页' }).click();
  await expect(page.getByRole('textbox', { name: '消息', exact: true })).toBeVisible();
  await expect(page.locator('button[data-session-id="A"]')).toContainText('Session A');
  expect(errors).toEqual([]);
});

test('Chinese new conversation preserves the user draft and localizes composer controls', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('rustx-locale-v1', 'zh'));
  await page.goto(`${fixtureOrigin}/test/fixtures/settings.html?conversation=ready`);
  await expect(page.locator('html')).toHaveAttribute('lang', 'zh-CN');
  await page.getByRole('button', { name: '新建会话', exact: true }).first().click();
  const input = page.getByRole('textbox', { name: '消息', exact: true });
  await input.fill('保留草稿 /raw/native');
  await expect(input).toHaveValue('保留草稿 /raw/native');
  await expect(page.getByRole('button', { name: '发送', exact: true })).toBeVisible();
  await page.getByRole('button', { name: '选择工作区', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Workspace A', exact: true }).click();
  await expect(page.locator('[data-model-select]')).toBeEnabled();
  await input.fill('/model');
  await expect(page.getByRole('listbox', { name: '模型', exact: true })).toBeVisible();
  await page.getByRole('option', { name: 'fixture/model', exact: true }).click();
  await expect(input).toHaveValue('');
  expect(await page.evaluate(() => (window as unknown as { rustxNativeRequests(): { method: string }[] }).rustxNativeRequests().filter(request => request.method === 'thread/start'))).toEqual([]);
});

test('Chinese approval localizes actions while preserving the native request reason', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('rustx-locale-v1', 'zh'));
  await page.goto(`${fixtureOrigin}/test/fixtures/agent.html?mode=approval`);
  const approval = page.getByRole('region', { name: '审批', exact: true });
  const details = approval.getByRole('group', { name: '审批详情', exact: true });
  await expect(details.getByText('bash', { exact: true })).toBeVisible();
  await expect(details.getByText('Developer approval required', { exact: true })).toBeVisible();
  await expect(details.getByText('目标 · conversation-A · tool-bash', { exact: true })).toBeVisible();
  await expect(details.getByText('权限模式 · 计划', { exact: true })).toBeVisible();
  await expect(details.locator('pre')).toHaveText(['printf rustX', JSON.stringify({ command: 'printf rustX' }, null, 2)]);
  await expect(approval.getByText('等待你的回复', { exact: true })).toBeVisible();
  await expect(approval.getByRole('button', { name: '拒绝', exact: true })).toBeVisible();
  await expect(approval.getByRole('button')).toHaveCount(2);
  await expect(page.getByRole('button', { name: '取消交互', exact: true })).toHaveCount(0);
  const allow = approval.getByRole('button', { name: '允许一次', exact: true });
  await expect(allow).toBeVisible();
  await allow.click();
  await expect(approval).toHaveCount(0);
  await expect(page.getByRole('textbox', { name: '消息', exact: true })).toBeVisible();
});
