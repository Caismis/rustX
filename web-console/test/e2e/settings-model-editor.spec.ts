import AxeBuilder from '@axe-core/playwright';
import { expect, test, type Locator, type Page } from '@playwright/test';
import { openSettingsPage } from './shell-actions';
import { captureEvidence, expectStableScreenshot } from './screenshot';

const fixture = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}/test/fixtures/settings.html`;
const provider = 'enterprise-inference-gateway-eu-central-primary-with-an-exceptionally-long-provider-identity';
const model = 'enterprise-reasoning-model-2026-09-long-context-preview-with-an-exceptionally-long-identity';
const settings = (page: Page) => page.getByRole('region', { name: 'Settings', exact: true });
const editor = (page: Page) => page.getByRole('dialog', { name: `Model ${model}`, exact: true });
const writes = (page: Page) => page.evaluate(() => (window as unknown as {rustxNativeRequests: () => {method:string}[]}).rustxNativeRequests().filter(request => request.method === 'configuration/sourceWrite').length);

async function replaceJson(editor: Locator, text: string) {
  // CodeMirror owns its selection. Use its select-all command instead of
  // fill()'s DOM Range, which an editor update can replace before insertion.
  await editor.press('ControlOrMeta+a');
  await editor.page().keyboard.insertText(text);
  await expect(editor).toHaveText(text, {useInnerText:true});
}

function runtimeErrors(page: Page) {
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', event => { if (['error','warning'].includes(event.type())) errors.push(event.text()); });
  return errors;
}
async function start(page: Page, theme: 'Light' | 'Dark', width: number, scenario = '') {
  const errors = runtimeErrors(page);
  await page.clock.setFixedTime(new Date('2026-10-21T12:00:00Z'));
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.setViewportSize({ width, height: width === 390 ? 844 : 1000 });
  await page.addInitScript(theme => localStorage.setItem('rustx-appearance-v1', theme.toLowerCase()), theme);
  await page.goto(scenario ? `${fixture}?scenario=${scenario}` : fixture);
  await expect(page).toHaveTitle('Session A — rustX');
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  return errors;
}
async function accessible(page: Page) {
  const result = await new AxeBuilder({page}).include('[role="dialog"][aria-label^="Model "], [role="dialog"][aria-label^="模型 "]').withTags(['wcag2a','wcag2aa','wcag21a','wcag21aa']).analyze();
  expect(result.violations.filter(item => item.impact === 'serious' || item.impact === 'critical')).toEqual([]);
}
async function noOverflow(page: Page) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  const box = (await editor(page).count()) ? await editor(page).boundingBox() : null;
  if (box) {
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual((page.viewportSize()!).width);
    expect(box.y + box.height).toBeLessThanOrEqual((page.viewportSize()!).height);
  }
}

test('authority replacement hides a retained model dialog and releases its focus scope on Home', async ({ page }) => {
  const errors = await start(page, 'Light', 1440);
  await openSettingsPage(page, 'Models');
  await settings(page).getByRole('button', { name: `${provider} →`, exact: true }).click();
  await settings(page).getByRole('listitem', { name: model, exact: true }).getByRole('button', { name: 'Edit Model', exact: true }).click();
  await expect(editor(page).getByLabel('Context window', { exact: true })).toBeFocused();
  const before = await writes(page);
  await page.evaluate(() => (window as unknown as { rustxReplaceAuthority(): Promise<void> }).rustxReplaceAuthority());
  const home = page.getByRole('button', { name: 'Home', exact: true });
  await expect(home).toHaveAttribute('aria-current', 'page');
  await expect(page.locator('[data-settings-page]')).toBeHidden();
  await expect(editor(page)).toHaveCount(0);
  await home.focus(); await expect(home).toBeFocused();
  await page.keyboard.press('Tab');
  await expect(page.getByRole('button', { name: 'Workflows', exact: true })).toBeFocused();
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  await expect(editor(page)).toBeVisible();
  expect(await writes(page)).toBe(before);
  expect(errors).toEqual([]);
});

for (const theme of ['Light', 'Dark'] as const) for (const width of [1440,390]) {
  test(`${theme} ${width}: provider icons are searchable, keyboard accessible and saved explicitly`, async ({page}) => {
    const errors = await start(page, theme, width, 'provider-save');
    await openSettingsPage(page, 'Models');
    await settings(page).getByRole('button', {name:`${provider} →`, exact:true}).click();
    const form = settings(page).getByRole('form', {name:'Provider '+provider, exact:true});
    const trigger = form.getByRole('button', {name:'Provider actions', exact:true});
    const openPicker = async () => {
      await trigger.click();
      await page.getByRole('menuitem', {name:'Choose provider icon', exact:true}).click();
    };
    await openPicker();
    const picker = page.getByRole('dialog', {name:'Choose provider icon', exact:true});
    const search = picker.getByRole('searchbox', {name:'Search icons', exact:true});
    await expect(search).toBeFocused();
    await captureEvidence(picker, `provider-icons-${theme.toLowerCase()}-${width}`);
    const accessibility = await new AxeBuilder({page}).include('[role="dialog"][aria-label="Choose provider icon"]').withTags(['wcag2a','wcag2aa','wcag21aa']).analyze();
    expect(accessibility.violations).toEqual([]);
    // Arrow keys move within the visual grid: Down/Up step by one full row
    // (the column count is derived from the rendered geometry, not hardcoded).
    await page.keyboard.press('Tab');
    const stride = await picker.getByRole('row').evaluateAll(rows => {
      const firstRowCount = rows.filter(row => Math.abs(row.getBoundingClientRect().y - rows[0].getBoundingClientRect().y) < 2).length;
      return Math.max(1, firstRowCount);
    });
    const at = async () => picker.getByRole('row').evaluateAll(rows => rows.findIndex(row => row === document.activeElement));
    expect(await at()).toBe(0);
    await page.keyboard.press('ArrowDown');
    expect(await at()).toBe(stride);
    await page.keyboard.press('ArrowUp');
    expect(await at()).toBe(0);
    await search.fill('no-such-vendor');
    await expect(picker.getByText('No matching icons.')).toBeVisible();
    await search.fill('openai');
    await expect(picker.getByRole('row')).toHaveCount(1);
    await captureEvidence(picker, `provider-monochrome-${theme.toLowerCase()}-${width}`);
    await page.keyboard.press('Tab');
    await expect(picker.getByRole('row', {name:'OpenAI', exact:true})).toBeFocused();
    await page.keyboard.press('Space');
    await expect(picker).toHaveCount(0);
    await expect(trigger).toBeFocused();
    await expect(form.locator('[data-provider-icon="openai"]')).toBeVisible();
    // The icon choice stages into the provider unit; the page footer commits it.
    await settings(page).getByRole('button', { name: 'Save', exact: true }).click();
    await expect.poll(() => writes(page)).toBe(1);
    await expect(form).toHaveAttribute('aria-busy', 'false');
    await expect(form.getByRole('button', {name:`Save Provider ${provider}`, exact:true})).toHaveCount(0);
    await openPicker();
    await page.keyboard.press('Escape');
    await expect(picker).toHaveCount(0);
    await expect(trigger).toBeFocused();
    expect(await writes(page)).toBe(1);
    expect(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth)).toBe(false);
    expect(errors).toEqual([]);
  });
  test(`${theme} ${width}: appearance stays on one row, model basic/advanced and footer remain usable`, async ({page}) => {
    const errors = await start(page, theme, width);
    const appearance = settings(page).getByRole('group', {name:'Appearance'});
    const choices = await appearance.getByRole('button').evaluateAll(nodes => nodes.map(node => {
      const {y,height} = node.getBoundingClientRect(); return {y,height};
    }));
    expect(choices).toHaveLength(3);
    expect(new Set(choices.map(item => item.y)).size).toBe(1);
    expect(Math.max(...choices.map(item=>item.height))-Math.min(...choices.map(item=>item.height))).toBeLessThan(1);
    await expectStableScreenshot(appearance, `appearance-${theme.toLowerCase()}-${width}.png`);
    await openSettingsPage(page, 'Models');
    // The page may reopen on the provider detail it last showed.
    const providerCard = settings(page).getByRole('button', {name:`${provider} →`, exact:true});
    const listBack = settings(page).getByRole('button', { name: 'Model Settings', exact: true });
    await Promise.race([providerCard.waitFor({state:'visible'}), listBack.waitFor({state:'visible'})]).catch(() => {});
    if (await listBack.isVisible()) await listBack.click();
    await providerCard.click();
    await expect(settings(page).getByRole('region', {name: provider, exact: true})).toBeFocused();
    await expect(settings(page).getByRole('heading', {level:1, name:provider, exact:true})).toBeVisible();
    // The provider detail opens under the same page head; capture the layout.
    await noOverflow(page);
    await expectStableScreenshot(settings(page), `providers-${theme.toLowerCase()}-${width}.png`);
    await settings(page).getByRole('listitem', {name:model, exact:true}).getByRole('button', { name: 'Edit Model', exact: true }).click();
    const modal = editor(page);
    const context = modal.getByLabel('Context window', {exact:true});
    await expect(context).toBeFocused();
    await expect(modal.getByText(/Smart configuration|智能配置/)).toHaveCount(0);
    await expect(modal.getByRole('button', {name:'Save Model '+model, exact:true})).toBeDisabled();
    await expect(modal.getByRole('button', {name:'Advanced configuration', exact:true})).toHaveAttribute('aria-expanded','false');
    await noOverflow(page); await accessible(page);
    expect((await modal.boundingBox())!.width).toBeLessThanOrEqual(Math.min(672, width - 32));
    await expectStableScreenshot(page, `model-basic-${theme.toLowerCase()}-${width}.png`);
    await modal.getByRole('button', {name:'Advanced configuration', exact:true}).click();
    await expect(modal.getByRole('button', {name:'Request defaults and protocol compatibility', exact:true})).toHaveCount(0);
    for (const name of ['Chat reasoning replay', 'Chat output field', 'Chat stream usage', 'Chat tool protocol', 'Responses storage']) {
      await expect(modal.getByLabel(name, {exact:true})).toHaveCount(0);
    }
    await expect(modal.getByRole('textbox', {name:'Model request parameters', exact:true})).toHaveCount(1);
    await expect(modal.getByRole('checkbox')).toHaveCount(2);
    await expect(modal.getByRole('checkbox', {name:'Tool calls', exact:true})).toHaveCount(0);
    await expect(modal.getByRole('checkbox', {name:'File', exact:true})).toHaveCount(0);
    await expect(modal.getByText('Output types', {exact:true})).toHaveCount(0);
    await modal.getByRole('checkbox', {name:'Image', exact:true}).first().uncheck();
    await context.fill('256000');
    await expect(modal.getByRole('button', {name:'Reset form', exact:true})).toBeEnabled();
    // Scrolling the body never moves its title or footer outside the dialog.
    await modal.getByRole('checkbox', {name:'Image',exact:true}).scrollIntoViewIfNeeded();
    await expect(modal.getByRole('heading', {name:'Edit Model', exact:true})).toBeInViewport();
    for (const name of ['Cancel','Reset form','Save Model '+model]) await expect(modal.getByRole('button', {name,exact:true})).toBeInViewport();
    await expectStableScreenshot(page, `model-advanced-${theme.toLowerCase()}-${width}.png`);
    await modal.getByRole('button', {name:'Reset form',exact:true}).click();
    await expect(context).toHaveValue('1048576');
    await expect(modal.getByRole('checkbox', {name:'Image',exact:true}).first()).toBeChecked();
    const addProfile = modal.getByRole('button', {name:'Add profile',exact:true});
    const identity = modal.getByRole('textbox', {name:'New profile identity',exact:true});
    const params = modal.getByRole('textbox', {name:'API parameters (JSON)',exact:true});
    await addProfile.click();
    await expect(identity).toBeFocused();
    await identity.fill('cancelled');
    await identity.press('Escape');
    await expect(modal.getByRole('button', {name:'Profile cancelled',exact:true})).toHaveCount(0);
    await expect(addProfile).toBeFocused();
    await expect(modal.getByRole('button', {name:'Save Model '+model,exact:true})).toBeDisabled();
    await addProfile.click();
    await identity.fill('low');
    await identity.press('Enter');
    await expect(modal.getByRole('button', {name:'Profile low',exact:true})).toHaveAttribute('aria-pressed','true');
    const lowValue = {reasoning:{effort:'low'}};
    await replaceJson(params, JSON.stringify(lowValue));
    await addProfile.click();
    await identity.fill('low');
    await identity.press('Enter');
    await expect(page.locator('[data-toast][data-foreground]')).toHaveText('low is already listed.');
    await identity.press('Escape');
    await addProfile.click();
    const high = 'high-with-an-exceptionally-long-profile-identity';
    await identity.fill(high);
    await identity.press('Enter');
    await expect(params).toHaveText(JSON.stringify({},null,2), {useInnerText:true});
    await modal.getByLabel('Model ID', { exact: true }).scrollIntoViewIfNeeded();
    await replaceJson(params, '{"request_params":');
    await modal.getByRole('button', {name:'Profile low',exact:true}).click();
    await expect(params).toHaveText('{"request_params":', {useInnerText:true});
    await expect(params).toBeFocused();
    await expect(modal.getByRole('button', {name:'Profile '+high,exact:true})).toHaveAttribute('aria-pressed','true');
    const highValue = {reasoning:{effort:'high'}};
    await modal.getByLabel('Profile output limit (optional)', {exact:true}).fill('16384');
    await replaceJson(params, JSON.stringify(highValue));
    await modal.getByRole('button', {name:'Profile low',exact:true}).click();
    await expect(params).toHaveText(JSON.stringify(lowValue,null,2), {useInnerText:true});
    await modal.getByRole('button', {name:'Profile '+high,exact:true}).click();
    await expect(params).toHaveText(JSON.stringify(highValue,null,2), {useInnerText:true});
    const profile = modal.getByRole('group',{name:'Profile '+high,exact:true});
    await expect(profile.getByRole('textbox')).toHaveCount(1);
    await expect(profile.getByRole('button', {name:'Format JSON: API parameters (JSON)',exact:true})).toHaveCount(1);
    await expect(profile.getByRole('spinbutton')).toHaveCount(1);
    await modal.getByText('Default profile',{exact:true}).scrollIntoViewIfNeeded();
    await noOverflow(page); await accessible(page);
    await expectStableScreenshot(modal, `model-profiles-${theme.toLowerCase()}-${width}.png`);
    await modal.getByRole('button', {name:'Reset form',exact:true}).click();
    await expect(params).toHaveCount(0);
    const modelParams = modal.getByRole('textbox', {name:'Model request parameters',exact:true});
    const jsonEditor = modal.locator('[data-json-editor]').filter({has:page.getByRole('textbox', {name:'Model request parameters',exact:true})});
    const format = jsonEditor.getByRole('button', {name:'Format JSON: Model request parameters',exact:true});
    await expect(jsonEditor.locator('.cm-gutters')).toHaveCount(0);
    await expect(format).toBeHidden();
    await expectStableScreenshot(jsonEditor, `model-parameters-empty-${theme.toLowerCase()}-${width}.png`);
    const emptyHeight = (await jsonEditor.locator('.cm-editor').boundingBox())!.height;
    await replaceJson(modelParams, '{"temperature":0.7}');
    await expect(jsonEditor.locator('.cm-lineNumbers')).toBeVisible();
    await expect(format).toBeVisible();
    expect((await jsonEditor.locator('.cm-editor').boundingBox())!.height).toBe(emptyHeight);
    await modelParams.press('ControlOrMeta+a');
    await modelParams.press('Backspace');
    await expect(jsonEditor.locator('.cm-gutters')).toHaveCount(0);
    await expect(modelParams).toBeFocused();
    await modelParams.press('ControlOrMeta+z');
    await expect(modelParams).toHaveText('{"temperature":0.7}', {useInnerText:true});
    await expect(jsonEditor.locator('.cm-lineNumbers')).toBeVisible();
    await modal.getByRole('button', {name:'Reset form',exact:true}).click();
    await expect(jsonEditor.locator('.cm-gutters')).toHaveCount(0);
    await context.fill('256000');
    await modal.getByRole('button', {name:'Cancel',exact:true}).click();
    const guard = page.getByRole('dialog', {name:'Discard unsaved changes?',exact:true});
    await guard.getByRole('button', {name:'Discard and leave',exact:true}).click();
    await expect(modal).toHaveCount(0);
    await settings(page).getByRole('listitem', {name:model, exact:true}).getByRole('button', { name: 'Edit Model', exact: true }).click();
    await expect(context).toHaveValue('1048576'); // Explicit Cancel + Discard abandons the whole unit.
    await context.fill('256000');
    await modal.getByRole('button', {name:'Close',exact:true}).click();
    await guard.getByRole('button', {name:'Keep editing',exact:true}).click();
    await expect(context).toHaveValue('256000'); // Keep editing retains the actor-owned draft.
    await modal.getByRole('button', {name:'Reset form',exact:true}).click();
    await expect(context).toHaveValue('1048576');
    expect(await writes(page)).toBe(0);
    await noOverflow(page);
    await expect(page.locator('vite-error-overlay')).toHaveCount(0);
    expect(errors).toEqual([]);
  });
}

test('provider creation validates the native name; API Key reveal is explicit and no navigation writes configuration', async ({page}) => {
  const errors = await start(page,'Light',1440);
  await openSettingsPage(page,'Models');
  await settings(page).getByRole('button',{name:'+ Add Provider',exact:true}).click();
  const add = page.getByRole('dialog',{name:'Add Provider',exact:true});
  await add.getByLabel('New Provider identity').fill('transport');
  await expect(add.getByRole('button',{name:'Continue'})).toBeDisabled();
  await expect(page.locator('[data-toast][data-foreground]')).toHaveText('This configuration name already exists.');
  await add.getByRole('button',{name:'Cancel'}).click();
  await settings(page).getByRole('button',{name:'transport →',exact:true}).click();
  const key = settings(page).getByLabel('API Key',{exact:true});
  if (!await key.isVisible()) {
    await settings(page).getByRole('button', { name: 'Provider actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Use an API Key', exact: true }).click();
  }
  await key.fill('fixture-only-value');
  await expect(key).toHaveAttribute('type','password');
  await settings(page).getByRole('button',{name:'Show',exact:true}).click();
  await expect(key).toHaveAttribute('type','text');
  await settings(page).getByRole('button',{name:'Hide',exact:true}).click();
  await expect(key).toHaveAttribute('type','password');
  expect(await writes(page)).toBe(0);
  expect(errors).toEqual([]);
});

test('Chinese settings use the same model dialog without Smart configuration', async ({page}) => {
  const errors = runtimeErrors(page);
  await page.addInitScript(() => localStorage.setItem('rustx-locale-v1','zh'));
  await page.goto(fixture);
  await page.getByRole('button',{name:'设置',exact:true}).click();
  await page.getByRole('group',{name:'外观',exact:true}).getByRole('button',{name:'深色',exact:true}).click();
  // Appearance applies immediately on General; no footer save exists there.
  await page.getByRole('tab',{name:'模型',exact:true}).click();
  await page.getByRole('button',{name:`${provider} →`,exact:true}).click();
  await page.getByRole('listitem',{name:model,exact:true}).getByRole('button', { name: '编辑模型', exact: true }).click();
  const modal = page.getByRole('dialog',{name:`模型 ${model}`,exact:true});
  await expect(modal.getByLabel('模型 ID',{exact:true})).toHaveValue(model);
  await modal.getByRole('button',{name:'高级配置',exact:true}).click();
  await expect(modal.getByText('智能配置',{exact:true})).toHaveCount(0);
  await expect(modal.getByRole('button',{name:'请求默认值与协议兼容性',exact:true})).toHaveCount(0);
  await expect(modal.getByRole('button',{name:'取消',exact:true})).toBeInViewport();
  await accessible(page);
  await expect(modal.getByText('输出类型',{exact:true})).toHaveCount(0);
  await expect(modal.getByRole('checkbox')).toHaveCount(2);
    await expect(modal.getByRole('checkbox', {name:'工具调用', exact:true})).toHaveCount(0);
  await expect(modal.getByRole('checkbox', {name:'文件', exact:true})).toHaveCount(0);
  await modal.getByText('输入类型',{exact:true}).scrollIntoViewIfNeeded();
  await expectStableScreenshot(modal,'model-advanced-zh-dark.png');
  for (const name of ['low', 'high']) {
    await modal.getByRole('button',{name:'添加预设',exact:true}).click();
    const identity = modal.getByRole('textbox',{name:'新预设标识',exact:true});
    await identity.fill(name);
    await identity.press('Enter');
  }
  await modal.getByLabel('预设输出上限（可选）', {exact:true}).fill('16384');
  await replaceJson(modal.getByRole('textbox',{name:'API 参数（JSON）',exact:true}), JSON.stringify({reasoning:{effort:'high'}},null,2));
  const profile = modal.getByRole('group',{name:'预设 high',exact:true});
  await expect(profile.getByRole('button', {name:'格式化 JSON：API 参数（JSON）',exact:true})).toHaveCount(1);
  await expect(profile.getByRole('spinbutton')).toHaveCount(1);
  await modal.getByText('默认预设',{exact:true}).scrollIntoViewIfNeeded();
  await accessible(page);
  await expectStableScreenshot(modal,'model-profiles-zh-dark.png');
  await expect(page.locator('vite-error-overlay')).toHaveCount(0);
  expect(errors).toEqual([]);
});
