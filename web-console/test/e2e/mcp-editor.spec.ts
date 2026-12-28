import { test, expect } from '@playwright/test';
import { editMcpConnection, openResourceModule } from './shell-actions';

for (const width of [1440, 390]) test(`MCP More actions opens Import by keyboard and pointer at ${width}px`, async ({ page }) => {
  await page.setViewportSize({ width, height: width === 390 ? 844 : 1000 });
  await page.goto(`http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}/test/fixtures/settings.html?scenario=mcp`);
  const surface = await openResourceModule(page, 'mcp', 'Global');
  const trigger = surface.getByRole('button', { name: 'More actions', exact: true });
  const menu = page.getByRole('menu');
  const importAction = menu.getByRole('menuitem', { name: 'Import', exact: true });
  const form = surface.getByRole('form', { name: 'New MCP server', exact: true });
  const json = form.getByRole('textbox', { name: 'Complete configuration', exact: true });

  await trigger.press('Enter');
  await expect(trigger).toHaveAttribute('aria-expanded', 'true');
  await expect(importAction).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(menu).toBeHidden();
  await expect(trigger).toHaveAttribute('aria-expanded', 'false');
  await expect(trigger).toBeFocused();
  await expect(form).toBeHidden();

  await page.keyboard.press('Enter');
  await expect(importAction).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(menu).toBeHidden();
  await expect(json).toBeVisible();

  await surface.getByRole('button', { name: 'MCP servers', exact: true }).click();
  await expect(form).toBeHidden();
  await trigger.click();
  await importAction.click();
  await expect(menu).toBeHidden();
  await expect(json).toBeVisible();
});

test('MCP Back guards unsaved JSON and footer Cancel resets the JSON and form together', async ({ page }) => {
  await page.goto(`http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}/test/fixtures/settings.html?scenario=mcp`);
  const surface = await openResourceModule(page, 'mcp', 'Global');
  await surface.getByRole('button', { name: '＋ New MCP server', exact: true }).click();
  await surface.getByLabel('Name', { exact: true }).fill('draft-mcp');
  await surface.getByLabel('Command', { exact: true }).fill('initial');
  await surface.getByRole('button', { name: 'Save', exact: true }).click();
  await editMcpConnection(surface, 'draft-mcp');
  await surface.getByLabel('Command', { exact: true }).fill('form-draft');
  await surface.getByRole('button', { name: 'JSON', exact: true }).click();
  const json = surface.getByLabel('Complete configuration', { exact: true });
  await json.fill('{unfinished');
  await surface.getByRole('button', { name: 'MCP servers', exact: true }).click();
  const modal = page.getByRole('dialog');
  await expect(modal).toBeVisible();
  await modal.getByRole('button', { name: 'Keep editing', exact: true }).click();
  await expect(json).toHaveText('{unfinished', { useInnerText: true });
  await expect(surface.getByRole('button', { name: 'Cancel', exact: true })).toBeEnabled();
  await surface.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect.poll(async () => JSON.parse(await json.innerText())['draft-mcp'].command).toBe('initial');
  await expect(surface.getByRole('button', { name: 'Save', exact: true })).toBeDisabled();
  await surface.getByRole('button', { name: 'Form', exact: true }).click();
  await expect(surface.getByLabel('Command', { exact: true })).toHaveValue('initial');
  await surface.getByRole('button', {name:'Add variable'}).click();
  await surface.getByLabel('Variable name').fill('TOKEN');
  await surface.getByLabel('Environment reference').fill('invalid');
  await expect(surface.getByRole('button', { name: 'Cancel', exact: true })).toBeEnabled();
  await surface.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(surface.getByLabel('Environment reference')).toHaveCount(0);
});

for (const width of [1440, 390]) test(`MCP compact creation form, reference rows and save at ${width}px`, async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.setViewportSize({width,height:1000});
  await page.addInitScript(() => { localStorage.setItem('rustx-locale-v1','en'); localStorage.setItem('rustx-appearance-v1','dark'); });
  await page.goto(`http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}/test/fixtures/settings.html?scenario=mcp`);
  await expect(page).toHaveTitle('Session A — rustX');
  await openResourceModule(page,'mcp','Global');
  await page.getByRole('button',{name:'＋ New MCP server',exact:true}).click();
  const form=page.getByRole('form',{name:'New MCP server'});
  await expect(page.getByRole('heading',{name:'New MCP server',exact:true,level:3})).toBeFocused();
  await expect(page.getByRole('tab',{name:'Global',exact:true})).toHaveCount(0);
  await expect(form.getByLabel('Command',{exact:true})).toBeVisible();
  await expect(form.getByLabel('Arguments (space-separated)',{exact:true})).toBeVisible();
  await expect(form.getByLabel('Command',{exact:true}).locator('xpath=ancestor::*[@data-slot="input-control"]')).toHaveCSS('height','36px');
  await expect(form.getByLabel('Command',{exact:true})).toHaveCSS('font-size','13px');
  await expect(form.getByRole('button',{name:'Add Arguments'})).toHaveCount(0);
  await expect(form.getByText(/New User definition|Empty list/)).toHaveCount(0);
  const type=await form.getByRole('group',{name:'Connection type',exact:true}).boundingBox();
  expect(type!.width).toBeLessThanOrEqual(240);
  if (width===1440) {
    expect((await form.getByLabel('Name',{exact:true}).locator('xpath=ancestor::*[@data-slot="input-control"]').boundingBox())!.width).toBe(640);
    expect((await form.boundingBox())!.height).toBeLessThan(480);
  }
  await expect(form.getByLabel('Environment reference',{exact:true})).toBeHidden();
  await expect(form.getByLabel('Working directory')).toHaveCount(0);
  await page.screenshot({path:`/tmp/rustx-mcp-compact-${width}.png`});
  await form.getByLabel('Command',{exact:true}).fill('npx');
  await form.getByLabel('Name',{exact:true}).fill('browser-compact');
  await expect(form.getByLabel('Command',{exact:true})).toHaveValue('npx');
  await form.getByLabel('Arguments (space-separated)',{exact:true}).fill('-y server --directory "/a b" ""');
  await form.getByRole('button',{name:'Add variable'}).click();
  await form.getByLabel('Variable name').fill('TOKEN');
  const references=form.getByLabel('Environment reference',{exact:true});
  await references.fill('literal');
  const saveButton=page.getByRole('button',{name:'Save',exact:true});
  await expect(saveButton).toBeEnabled();
  await saveButton.scrollIntoViewIfNeeded();
  await expect(saveButton).toBeInViewport({ratio:1});
  await expect(references).toHaveAttribute('aria-invalid','true');
  await references.fill('$TOKEN');
  await expect(references).toHaveAttribute('aria-invalid','false');
  await page.getByRole('button',{name:'Save',exact:true}).click();
  await expect(page.getByRole('listitem',{name:'browser-compact'})).toBeVisible();
  await page.getByRole('button',{name:'MCP browser-compact',exact:true}).click();
  await expect(page.getByRole('region',{name:'MCP servers',exact:true}).getByText('Global',{exact:true}).first()).toBeVisible();
  await page.getByRole('tab',{name:'Connection',exact:true}).click();
  await page.getByRole('button',{name:'JSON',exact:true}).click();
  const json=page.getByLabel('Complete configuration',{exact:true});
  const completeEditor=page.locator('[data-json-editor]').filter({has:json});
  expect(JSON.parse(await json.innerText())['browser-compact']).toMatchObject({command:'npx',args:['-y','server','--directory','/a b',''],sensitive_env:{TOKEN:'$TOKEN'}});
  await json.fill('');
  await expect(page.getByRole('button',{name:'Save',exact:true})).toBeEnabled();
  await expect(json).toHaveAttribute('aria-invalid','true');
  await expect(completeEditor).toHaveAttribute('data-empty','true');
  await expect(completeEditor.locator('.cm-gutters')).toHaveCount(0);
  await json.fill('{"type":');
  await expect(page.getByRole('button',{name:'Save',exact:true})).toBeEnabled();
  await json.fill('{"type":"http","url":"https://example.com/mcp","sensitive_headers":{"Authorization":"$AUTH"}}');
  await page.getByRole('button',{name:'Format JSON: Complete configuration',exact:true}).click();
  await expect(json).toHaveText(JSON.stringify({type:'http',url:'https://example.com/mcp',sensitive_headers:{Authorization:'$AUTH'}},null,2),{useInnerText:true});
  await page.getByRole('button',{name:'Save',exact:true}).click();
  await expect(page.getByRole('listitem',{name:'browser-compact'})).toContainText('https://example.com/mcp');
  expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBe(true);
  await expect(page.locator('vite-error-overlay')).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('Chinese MCP reference states contain only the intended controls', async ({page}) => {
  await page.setViewportSize({width:1440,height:1000});
  await page.addInitScript(() => { localStorage.setItem('rustx-locale-v1','zh'); localStorage.setItem('rustx-appearance-v1','dark'); });
  await page.goto(`http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}/test/fixtures/settings.html?scenario=mcp`);
  await page.getByRole('button',{name:'MCP 服务器',exact:true}).click();
  const surface=page.getByRole('region',{name:'MCP 服务器',exact:true});
  const listBack=surface.getByRole('button',{name:'MCP 服务器',exact:true});
  if (await listBack.isVisible()) await listBack.click();
  await page.getByRole('tab',{name:'全局',exact:true}).click();
  await expect(surface.getByText('尚未安装 MCP 服务器',{exact:true})).toBeVisible();
  await surface.screenshot({path:'/tmp/rustx-mcp-list-zh.png'});
  await page.getByRole('button',{name:'＋ 新建 MCP 服务器',exact:true}).click();
  const form=page.getByRole('form',{name:'新建 MCP 服务器'});
  await expect(form.getByLabel('名称',{exact:true})).toBeVisible();
  await expect(form.getByText(/高级选项|工作目录|保留现有|空列表|新建 用户 定义/)).toHaveCount(0);
  await surface.screenshot({path:'/tmp/rustx-mcp-form-zh.png'});
  await form.getByText('添加环境变量',{exact:true}).click();
  await expect(form.getByLabel('环境变量引用',{exact:true})).toBeVisible();
  await surface.screenshot({path:'/tmp/rustx-mcp-env-zh.png'});
  await form.getByLabel('变量名').fill('TOKEN');
  await form.getByLabel('环境变量引用').fill('$TOKEN');
  await form.getByRole('button',{name:'删除'}).click();
  await page.getByRole('button',{name:'JSON',exact:true}).click();
  await expect(form.getByLabel('名称',{exact:true})).toHaveCount(0);
  await expect(form.getByLabel('完整配置',{exact:true})).toHaveText(JSON.stringify({'my-mcp-server':{type:'stdio',command:'',args:[],sensitive_env:{}}},null,2), {useInnerText:true});
  await surface.screenshot({path:'/tmp/rustx-mcp-json-zh.png'});
  await surface.getByRole('button',{name:'MCP 服务器',exact:true}).click();
  const guardDialog=page.getByRole('dialog');
  if (await guardDialog.isVisible()) await guardDialog.getByRole('button',{name:'放弃并离开',exact:true}).click();
  await expect(surface.getByText('尚未安装 MCP 服务器',{exact:true})).toBeVisible();
});

for (const width of [1440, 390]) test(`MCP connectivity indicators match across scopes at ${width}px`, async ({page}) => {
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.setViewportSize({width,height:1000});
  await page.addInitScript(({ width }) => { localStorage.setItem('rustx-locale-v1','en'); localStorage.setItem('rustx-appearance-v1', width === 1440 ? 'dark' : 'light'); }, { width });
  await page.goto(`http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}/test/fixtures/settings.html?scenario=mcp-probe`);
  await openResourceModule(page,'mcp','Global');
  const region=page.getByRole('region',{name:'MCP servers',exact:true});
  for (const scope of ['User','Workspace A']) {
    const surface=region.getByRole('group',{name:scope === 'User' ? 'Global' : 'Workspace',exact:true});
    if(scope !== 'User') {
      await openResourceModule(page,'mcp','Workspace A');
    }
    const inherited = region.getByRole('group',{name:'Available from Global',exact:true});
    if (scope === 'Workspace A') {
      for (const name of ['exa','broken']) {
        await expect(inherited.getByRole('listitem',{name,exact:true}).locator('[data-status]')).toHaveAttribute('data-status','unknown');
        await inherited.getByRole('button',{name:`Actions for ${name}`,exact:true}).click();
        await expect(page.getByRole('menuitem',{name:'Test connection'})).toHaveCount(0);
        await page.keyboard.press('Escape');
      }
    }
    await expect(surface.getByRole('listitem',{name:'exa'}).locator('[data-status]')).toHaveAttribute('data-status','unknown');
    for (const name of ['exa', 'broken']) {
      await surface.getByRole('button',{name:`Actions for ${name}`,exact:true}).click();
      await page.getByRole('menuitem',{name:'Test connection'}).click();
    }
    await expect(surface.getByRole('listitem',{name:'exa'}).locator('[data-status]')).toHaveAttribute('data-status','reachable');
    await expect(surface.getByRole('listitem',{name:'broken'}).locator('[data-status]')).toHaveAttribute('data-status','connection_failed');
    await expect(surface.getByRole('listitem',{name:'exa'}).locator('[data-status]')).toHaveCSS('background-color',await page.locator('body').evaluate(el=>{
      const probe=el.appendChild(document.createElement('span'));
      probe.style.backgroundColor='var(--success)';
      const color=getComputedStyle(probe).backgroundColor;
      probe.remove();
      return color;
    }));
    await page.getByRole('region',{name:'MCP servers',exact:true}).getByRole('button',{name:'Refresh',exact:true}).click();
    await expect(page.getByRole('region',{name:'MCP servers',exact:true}).getByRole('button',{name:'Refresh',exact:true})).toBeEnabled();
    await expect(surface.getByRole('img',{name:'Connection test succeeded.'})).toBeVisible();
    if (scope === 'Workspace A') {
      for (const name of ['exa','broken']) await expect(inherited.getByRole('listitem',{name,exact:true}).locator('[data-status]')).toHaveAttribute('data-status','unknown');
    }
  }
  await region.screenshot({path:`/tmp/rustx-mcp-probes-${width}.png`});
  expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBe(true);
  expect(errors).toEqual([]);
});

test('MCP direct bearer is masked, omitted from JSON and retained on edit', async ({page}) => {
  await page.goto(`http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}/test/fixtures/settings.html?scenario=mcp`);
  const surface = await openResourceModule(page, 'mcp', 'Global');
  const button = (name: string) => surface.getByRole('button', {name, exact:true});
  await button('＋ New MCP server').click();
  await surface.getByLabel('Name', {exact:true}).fill('docs');
  await button('URL').click();
  await surface.getByLabel('URL', {exact:true}).fill('https://example.com/mcp');
  await button('Bearer token').click();
  const token = surface.getByLabel('Token or environment variable');
  await token.fill('fake-test-secret');
  await expect(token).toHaveAttribute('type','password');
  await button('JSON').click();
  await expect(surface).toContainText('stored_bearer');
  await expect(surface).not.toContainText('fake-test-secret');
  await button('Form').click();
  await expect(token).toHaveValue('fake-test-secret');
  await button('Save').click();
  await editMcpConnection(surface.getByRole('listitem', {name:'docs'}), 'docs');
  await expect(token).toHaveValue('');
  await expect(token).toHaveAttribute('placeholder','••••••••');
  await surface.getByLabel('URL', {exact:true}).fill('https://other.example.com/mcp');
  await button('Save').click();
  await expect(surface.getByRole('alert')).toContainText('Enter a token for this server address');
  await token.fill('replacement');
  await button('Save').click();
  await expect(surface.getByRole('listitem', {name:'docs'})).toBeVisible();
});

test('MCP card shows the saved description, falls back to its URL and keeps policy off the row', async ({page}) => {
  await page.goto(`http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}/test/fixtures/settings.html?scenario=mcp`);
  const surface = await openResourceModule(page, 'mcp', 'Global');
  await surface.getByRole('button', { name: '＋ New MCP server' }).click();
  await surface.getByLabel('Name', { exact: true }).fill('docs');
  const description = surface.getByLabel('Description (optional)', { exact: true });
  await description.fill('Browse documentation');
  await surface.getByRole('button', { name: 'URL', exact: true }).click();
  const url = 'https://example.com/mcp';
  await surface.getByLabel('URL', { exact: true }).fill(url);
  const save = surface.getByRole('button', { name: 'Save', exact: true });
  await save.click();
  const row = surface.getByRole('listitem', { name: 'docs' });
  await expect(row).toContainText('Browse documentation');
  await expect(row).not.toContainText(url);
  await expect(row.getByRole('switch')).toBeVisible();
  await expect(row.getByRole('button')).toHaveCount(2);
  await row.getByRole('button', { name: 'Actions for docs' }).click();
  await page.getByRole('menuitem', { name: 'Tool access' }).click();
  await expect(page.getByRole('dialog', { name: 'docs' }).getByRole('combobox', { name: 'Tool selection' })).toBeVisible();
  await page.keyboard.press('Escape');
  await editMcpConnection(row, 'docs');
  await expect(description).toHaveValue('Browse documentation');
  await description.clear();
  await save.click();
  await expect(row).toContainText(url);
});

for (const width of [1440,390]) test(`MCP authentication and remote sign-in at ${width}px`,async ({ page })=>{
  await page.setViewportSize({width,height:900});
  await page.addInitScript(()=>{window.open=()=>null;});
  await page.goto(`http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}/test/fixtures/settings.html?scenario=mcp&oauth`);
  const surface=await openResourceModule(page,'mcp','Global');
  const button=(name:string)=>surface.getByRole('button',{name,exact:true});
  await button('＋ New MCP server').click();
  await surface.getByLabel('Name',{exact:true}).fill('docs');
  await button('URL').click();
  const url=surface.getByLabel('URL',{exact:true});
  await url.fill('https://docs.example.org/mcp');
  await expect(button('None')).toHaveAttribute('aria-pressed','true');
  await button('Bearer token').click();
  const token=surface.getByLabel('Token or environment variable');
  await token.fill('$invalid-name');
  await expect(token).toHaveAttribute('aria-invalid','true');
  await token.fill('$MCP_TOKEN');
  await expect(token).toHaveAttribute('type','text');
  await button('OAuth').click();
  await expect(token).toHaveCount(0);
  await expect(button('Connect and authorize')).toHaveCount(0);
  await expect(surface.getByText('Account',{exact:true})).toHaveCount(0);
  await expect(surface.getByLabel('Client ID')).toHaveCount(0);
  await button('Save').click();
  await button('Connect and authorize').click();
  await button('Cancel sign-in').click();
  await button('Connect and authorize').click();
  await surface.getByText('Signing in on another device?').click();
  const paste=surface.getByLabel('Paste the redirect URL');
  await paste.fill('invalid');
  await button('Finish sign-in').click();
  await expect(surface.getByRole('alert')).toContainText('full address');
  await paste.fill('http://127.0.0.1:8123/callback?code=test&state=nonce');
  await button('Finish sign-in').click();
  const account = button('Account actions');
  await expect(account).toBeVisible();
  await account.click();
  await page.getByRole('menuitem',{name:'Reauthorize'}).click();
  await button('Cancel sign-in').click();
  await expect(account).toBeVisible();
  expect(await surface.evaluate(el=>el.scrollWidth<=el.clientWidth)).toBe(true);
  await url.fill('https://other.example.org/mcp');
  await expect(account).toHaveCount(0);
  await expect(button('Connect and authorize')).toHaveCount(0);
  await url.fill('https://docs.example.org/mcp');
  await expect(surface.getByText('notes:read notes:write')).toBeVisible();
  await expect(button('Cancel sign-in')).toHaveCount(0);
  await account.click();
  await page.getByRole('menuitem',{name:'Reauthorize'}).click();
  await expect(surface.getByRole('link',{name:'Open sign-in page'})).toHaveAttribute('href','https://signin.example.invalid/authorize?scope=notes:read+notes:write');
  await button('Cancel sign-in').click();
  await expect(surface.getByText('notes:read notes:write')).toBeVisible();
  await account.click();
  await page.getByRole('menuitem',{name:'Disconnect'}).click();
  await button('Connect and authorize').click();
  await button('Cancel sign-in').click();
  await expect(button('Connect and authorize')).toBeVisible();
  await expect(button('Disconnect')).toHaveCount(0);
  await button('Local command').click();
  await expect(button('OAuth')).toHaveCount(0);
});
