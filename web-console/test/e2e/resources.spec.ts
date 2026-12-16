import AxeBuilder from '@axe-core/playwright';
import {expect,test,type Locator,type Page,type Route} from '@playwright/test';
import {existsSync,mkdirSync,readdirSync,readFileSync,statSync,symlinkSync,unlinkSync,writeFileSync} from 'node:fs';
import {join} from 'node:path';
import {PNG} from 'pngjs';
import {startDogfood} from './dogfood-server';
import {routeWorkspaceHost} from './workspace-host';
import {choose,connectRemote,editMcpConnection,newSubagent,openResourceModule,openSettingsPage,returnHome} from './shell-actions';
import { selectCossOption } from './coss-select';
import {captureEvidence} from './screenshot';
import {wireProbe} from './wire-probe';

async function workspace(page:Page,scope:Locator) {
 await scope.getByRole('tab',{name:'Workspace',exact:true}).click();
 await scope.getByRole('button',{name:'Choose Workspace',exact:true}).click();
 await page.getByRole('menuitem',{name:'Workspace A',exact:true}).click();
}
async function checkCatalogView(scope: Locator, item: Locator) {
  await expect(item).toBeVisible();
  expect(await scope.locator(':scope > div').evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
}

test('Workspace subagents save 64 KiB UTF-8 prompts through the configuration carrier', async ({ page }) => {
  const fixture = await startDogfood();
  const sizes: number[] = [];
  try {
    await routeWorkspaceHost(page, fixture, undefined, (request, response) => {
      if (request.url().endsWith('/configuration-write')) {
        expect(response.status).toBe(200);
        sizes.push(Buffer.from(request.postDataJSON().data, 'base64').length);
      }
    });
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    const surface = await openResourceModule(page, 'subagents', 'Workspace A');
    await newSubagent(surface, 'boundary');
    const prompt = surface.getByRole('textbox', { name: 'System prompt', exact: true });
    const edit = surface.getByRole('listitem', { name: 'boundary', exact: true }).getByRole('button', { name: 'boundary', exact: true });
    await page.context().grantPermissions(['clipboard-write', 'clipboard-read']);
    for (const value of ['a'.repeat(65_536), '🦀"\\\n\t'.repeat(8192)]) {
      expect(Buffer.byteLength(value)).toBe(65_536);
      sizes.length = 0;
      await page.evaluate(text => navigator.clipboard.writeText(text), value);
      await prompt.selectText();
      await prompt.press('Control+v');
      await expect(prompt).toHaveValue(value);
      await surface.getByRole('button', { name: 'Save', exact: true }).click();
      await edit.click();
      await expect(prompt).toHaveValue(value);
      expect(sizes[0]).toBe(65_536);
      expect(sizes.length).toBeGreaterThan(1);
    }
  } finally { await fixture.stop(false); }
});

test('subagent icons reuse the offline picker and persist to the owning Workspace', async ({ page }) => {
  const fixture = await startDogfood();
  const errors: string[] = [];
  const remoteIconRequests: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('request', request => {
    if (new URL(request.url()).hostname.includes('iconify')) remoteIconRequests.push(request.url());
  });
  const workspaceProfiles = join(fixture.workspaceA, '.agents/agents');
  const workspaceProfile = join(workspaceProfiles, 'icon-reviewer.toml');
  const globalProfile = join(fixture.directory, 'home/rustx/.agents/agents/icon-reviewer.toml');
  try {
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await expect(page).toHaveTitle(/rustX/);
    const surface = await openResourceModule(page, 'subagents', 'Workspace A');
    const create = await newSubagent(surface, 'icon-reviewer');
    const picker = surface.getByRole('button', { name: 'Choose subagent icon', exact: true });
    const search = surface.getByRole('searchbox');
    const save = surface.getByRole('button', { name: 'Save', exact: true });
    await picker.click();
    await expect(search).toBeFocused();
    await search.fill('shield-check');
    await search.press('Enter');
    await expect(create).toBeVisible();
    expect(existsSync(workspaceProfile)).toBe(false);
    await captureEvidence(page, 'subagent-icon-picker-desktop');
    await surface.getByRole('option', { name: 'shield-check', exact: true }).click();
    await expect(picker).toBeFocused();
    await expect(picker.locator('svg.iconify--lucide')).toBeVisible();
    await save.click();
    const card = surface.getByRole('listitem', { name: 'icon-reviewer', exact: true });
    await expect(card.locator('svg.iconify--lucide')).toBeVisible();
    expect(readFileSync(workspaceProfile, 'utf8')).toMatch(/^icon = ["']lucide:shield-check["']/m);
    expect(existsSync(globalProfile)).toBe(false);

    await page.setViewportSize({ width: 390, height: 844 });
    await page.emulateMedia({ colorScheme: 'dark' });
    await surface.getByRole('button', { name: 'List view', exact: true }).click();
    const row = surface.getByRole('listitem', { name: 'icon-reviewer', exact: true });
    await expect(row.locator('svg.iconify--lucide')).toBeVisible();
    await row.getByRole('button', { name: 'icon-reviewer', exact: true }).click();
    await picker.click();
    await search.fill('shield-check');
    await expect(surface.getByRole('option', { name: 'shield-check', exact: true })).toHaveAttribute('aria-selected', 'true');
    await expect.poll(() => search.evaluate(element => {
      const bounds = element.getBoundingClientRect();
      const clip = element.closest('[data-resource-module]')!.getBoundingClientRect();
      return bounds.left >= clip.left && bounds.right <= Math.min(clip.right, innerWidth)
        && element === document.elementFromPoint(bounds.left + 4, bounds.top + bounds.height / 2);
    }), { timeout: 10_000 }).toBe(true);
    await captureEvidence(page, 'subagent-icon-picker-mobile');
    await search.press('Escape');
    await expect(picker).toBeFocused();
    await picker.click();
    await surface.getByRole('button', { name: 'Reset icon' }).click();
    await expect(picker).toBeFocused();
    await expect(picker.locator('svg.iconify--lucide')).toHaveCount(0);
    await save.click();
    await expect(row.getByRole('button', { name: 'icon-reviewer', exact: true })).toBeVisible();
    await expect(row.locator('svg.iconify--lucide')).toHaveCount(0);
    expect(readFileSync(workspaceProfile, 'utf8')).not.toMatch(/^icon\s*=/m);
    expect(remoteIconRequests).toEqual([]);
    expect(errors).toEqual([]);
  } finally { await fixture.stop(false); }
});

test('skill cards render, edit and upload package display information from the workspace', async ({page}) => {
  const f = await startDogfood();
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    const global = join(f.directory, 'home/rustx/.agents/skills/pdf-guide');
    const local = join(f.workspaceA, '.agents/skills/review-guide');
    const instructions = (name: string) => `---\nname: ${name}\ndescription: Full runtime description.\n---\nOriginal instructions.\n`;
    for (const [directory, name] of [[global, 'pdf-guide'], [local, 'review-guide']]) {
      mkdirSync(directory, {recursive: true});
      writeFileSync(join(directory, 'SKILL.md'), instructions(name));
    }
    mkdirSync(join(global, 'agents'));
    mkdirSync(join(global, 'assets'));
    const globalAssets = join(global, 'assets');
    const originalIcon = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="8" cy="8" r="6" fill="red"/></svg>';
    writeFileSync(join(globalAssets, 'pdf.svg'), originalIcon);
    const globalMetadata = join(global, 'agents/openai.yaml');
    const localMetadata = join(local, 'agents/openai.yaml');
    writeFileSync(globalMetadata, [
      'interface:', '  display_name: PDF Toolkit', '  short_description: Extract PDF content',
      '  icon_small: ./assets/pdf.svg', '  icon: lucide:file-text', '  brand_color: "#FF0000"',
      'policy:', '  allow_implicit_invocation: false', '',
    ].join('\n'));

    await page.setViewportSize({width: 1440, height: 1000});
    await routeWorkspaceHost(page, f);
    await page.goto('/');
    await connectRemote(page, f.endpoint, f.token);
    const skills = await openResourceModule(page, 'skills', 'Workspace A');
    await skills.getByRole('searchbox').fill('Extract PDF');
    const pdf = skills.getByRole('listitem', {name: 'PDF Toolkit', exact: true});
    await expect(pdf).toContainText('Extract PDF content');
    await expect(pdf).toContainText('pdf-guide');
    await expect(pdf.locator('img')).toHaveAttribute('src', /^data:image\/svg\+xml;base64,/);
    await expect.poll(() => pdf.locator('img').evaluate(img => (img as HTMLImageElement).naturalWidth)).toBeGreaterThan(0);
    await skills.getByRole('searchbox').clear();
    const backToList = skills.getByRole('button', {name: 'Skills', exact: true});
    const save = async (editor: Locator) => {
      const saveButton = editor.getByRole('button', {name: 'Save', exact: true});
      await saveButton.click();
      // A committed save clears the staged draft only once the refreshed
      // display lands, so the footer settling is the write acknowledgement.
      await expect(saveButton).toBeDisabled({ timeout: 20000 });
    };
    const cancel = async (editor: Locator) => {
      const cancelButton = editor.getByRole('button', {name: 'Cancel', exact: true});
      if (await cancelButton.isEnabled()) await cancelButton.click();
      await expect(cancelButton).toBeDisabled();
    };
    // Display metadata edits stage into an in-page detail view (not a dialog):
    // the shared footer commits them, and '← Skills' returns to the catalog.
    const edit = async (name: string) => {
      await skills.getByRole('button', {name: `Actions for ${name}`, exact: true}).click();
      await page.getByRole('menuitem', {name: 'Edit display information', exact: true}).click();
      const editor = skills;
      await expect(editor.getByRole('heading', {name: 'Edit display information', exact: true})).toBeVisible();
      return editor;
    };
    const upload = async (editor: Locator, file: {name: string; mimeType: string; buffer: Buffer}) => {
      const choosing = page.waitForEvent('filechooser');
      await editor.getByRole('button', {name: 'Upload image', exact: true}).click();
      await (await choosing).setFiles(file);
    };
    const updatedIcon = {
      name: 'updated-pdf.svg', mimeType: 'image/svg+xml', buffer: Buffer.from(originalIcon.replace('red', '#5369dc')),
    };
    const globalEditor = await edit('PDF Toolkit');
    await expect(globalEditor.getByLabel('Small icon path')).toHaveValue('./assets/pdf.svg');
    await globalEditor.getByLabel('Short description').fill('Review PDF pages');
    await save(globalEditor);
    await backToList.click();
    await expect(pdf).toContainText('Review PDF pages');
    expect(readFileSync(globalMetadata, 'utf8')).toContain('brand_color:');
    expect(readFileSync(globalMetadata, 'utf8')).toContain('allow_implicit_invocation: false');
    expect(existsSync(localMetadata)).toBe(false);

    const staleEditor = await edit('PDF Toolkit');
    const externalEdit = readFileSync(globalMetadata, 'utf8').replace('Review PDF pages', 'Inspect a PDF');
    writeFileSync(globalMetadata, externalEdit);
    await upload(staleEditor, updatedIcon);
    await expect(staleEditor.getByText(updatedIcon.name)).toBeVisible();
    await staleEditor.getByRole('button', {name: 'Save', exact: true}).click();
    // The page-level save surfaces a CAS conflict in the shared footer, after
    // the remote write roundtrip refuses the stale base.
    await expect(staleEditor.getByRole('alert')).toBeVisible({ timeout: 20000 });
    expect(readFileSync(globalMetadata, 'utf8')).toBe(externalEdit);
    expect(readdirSync(globalAssets)).toEqual(['pdf.svg']);
    await cancel(staleEditor);
    await backToList.click();
    await expect(pdf).toContainText('Inspect a PDF');

    const uploadedPreview = `data:image/svg+xml;base64,${updatedIcon.buffer.toString('base64')}`;
    const previewOnly = await edit('PDF Toolkit');
    await upload(previewOnly, updatedIcon);
    await expect(previewOnly.locator('img')).toHaveAttribute('src', uploadedPreview);
    await cancel(previewOnly);
    await backToList.click();
    expect(readdirSync(globalAssets)).toEqual(['pdf.svg']);
    expect(readFileSync(globalMetadata, 'utf8')).toBe(externalEdit);

    const globalUpload = await edit('PDF Toolkit');
    await upload(globalUpload, {name: 'too-big.png', mimeType: 'image/png', buffer: Buffer.alloc(32 * 1024 + 1)});
    await expect(globalUpload.getByRole('alert')).toContainText('32 KiB');
    await expect(globalUpload.getByRole('button', {name: 'Save', exact: true})).toBeDisabled();
    await upload(globalUpload, updatedIcon);
    await expect(globalUpload.locator('img')).toHaveAttribute('src', uploadedPreview);
    await expect(globalUpload.getByRole('alert')).toHaveCount(0);
    await captureEvidence(globalUpload, 'skill-icon-upload-desktop');
    await save(globalUpload);
    await backToList.click();
    await expect(pdf.locator('img')).toHaveAttribute('src', uploadedPreview);
    const globalYaml = readFileSync(globalMetadata, 'utf8');
    const globalIconPath = globalYaml.match(/icon_small: (\.\/assets\/icon-[0-9a-f]{64}\.svg)/)?.[1];
    expect(globalIconPath).toBeDefined();
    expect(readFileSync(join(global, globalIconPath!))).toEqual(updatedIcon.buffer);
    expect(readFileSync(join(globalAssets, 'pdf.svg'), 'utf8')).toBe(originalIcon);
    expect(globalYaml).toContain('brand_color:');
    const savedGlobalAssets = readdirSync(globalAssets);
    const repeatUpload = await edit('PDF Toolkit');
    await upload(repeatUpload, updatedIcon);
    await expect(repeatUpload.getByText(updatedIcon.name)).toBeVisible();
    await save(repeatUpload);
    await backToList.click();
    expect(readdirSync(globalAssets)).toEqual(savedGlobalAssets);

    await page.setViewportSize({width: 390, height: 844});
    const workspaceEditor = await edit('review-guide');
    await workspaceEditor.getByLabel('Display name').fill('Review Toolkit');
    await workspaceEditor.getByLabel('Short description').fill('Review workspace changes');
    await workspaceEditor.getByRole('button', {name: 'Choose Iconify icon', exact: true}).click();
    await workspaceEditor.getByRole('searchbox', {name: 'Search icons', exact: true}).fill('book-open');
    await workspaceEditor.getByRole('option', {name: 'book-open', exact: true}).click();
    await save(workspaceEditor);
    await backToList.click();
    const review = skills.getByRole('listitem', {name: 'Review Toolkit', exact: true});
    await expect(review).toContainText('Review workspace changes');
    await expect(review.locator('svg.iconify')).toBeVisible();
    expect(readFileSync(localMetadata, 'utf8')).toContain('icon: lucide:book-open');
    expect(readFileSync(join(local, 'SKILL.md'), 'utf8')).toBe(instructions('review-guide'));

    const png = new PNG({width: 32, height: 32});
    for (let i = 0; i < png.data.length; i += 4) png.data.set([74, 150, 105, 255], i);
    const image = {name: 'workspace-icon.png', mimeType: 'image/png', buffer: PNG.sync.write(png)};
    const workspaceUpload = await edit('Review Toolkit');
    await upload(workspaceUpload, image);
    const workspacePreview = `data:image/png;base64,${image.buffer.toString('base64')}`;
    await expect(workspaceUpload.locator('img')).toHaveAttribute('src', workspacePreview);
    await captureEvidence(workspaceUpload, 'skill-icon-upload-mobile');
    // An assets directory redirected outside this skill must refuse the upload.
    const localAssets = join(local, 'assets');
    symlinkSync(globalAssets, localAssets);
    await workspaceUpload.getByRole('button', {name: 'Save', exact: true}).click();
    await expect(workspaceUpload.getByRole('alert')).toBeVisible();
    expect(readFileSync(localMetadata, 'utf8')).toContain('icon: lucide:book-open');
    expect(readdirSync(globalAssets)).toEqual(savedGlobalAssets);
    unlinkSync(localAssets);
    await save(workspaceUpload);
    await backToList.click();
    await expect(review.locator('img')).toHaveAttribute('src', workspacePreview);
    const localYaml = readFileSync(localMetadata, 'utf8');
    const localIconPath = localYaml.match(/icon_small: (\.\/assets\/icon-[0-9a-f]{64}\.png)/)?.[1];
    expect(localIconPath).toBeDefined();
    expect(readFileSync(join(local, localIconPath!))).toEqual(image.buffer);
    expect(localYaml).not.toContain('icon: lucide:book-open');
    expect(readFileSync(globalMetadata, 'utf8')).toBe(globalYaml);
    const reopened = await edit('Review Toolkit');
    await expect(reopened.locator('img')).toHaveAttribute('src', workspacePreview);
    await backToList.click();
    await review.getByRole('button', {name: 'Review Toolkit', exact: true}).click();
    await expect(skills.getByRole('heading', {name: 'Review Toolkit', exact: true})).toBeVisible();
    await expect(skills).toContainText('Original instructions.');
    expect(errors).toEqual([]);
  } finally { await f.stop(false); }
});

test('skill directories copy, move and delete from their exact scopes', async ({page}) => {
  const fixture = await startDogfood();
  const errors: string[] = [];
  const wire = await wireProbe(page);
  let deletingGlobal = false;
  let catalogBeforeSourceRefresh: Set<string | number> | undefined;
  page.on('pageerror', error => errors.push(error.message));
  try {
    const user = join(fixture.directory, 'home/rustx/.agents/skills');
    const local = join(fixture.workspaceA, '.agents/skills');
    const body = '\r\n# Skill instructions\r\nRead references before continuing.\r\n';
    const icon = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="8" cy="8" r="5"/></svg>';
    const seed = (root: string, name: string, description: string) => {
      const directory = join(root, name);
      for (const folder of ['agents', 'assets', 'references/empty', 'scripts']) {
        mkdirSync(join(directory, folder), {recursive: true});
      }
      writeFileSync(join(directory, 'SKILL.md'), `---\r\nname: ${name}\r\ndescription: ${description}\r\n---${body}`);
      writeFileSync(join(directory, 'agents/openai.yaml'), 'interface:\n  short_description: Portable skill package\n  icon_small: ./assets/icon.svg\n');
      writeFileSync(join(directory, 'assets/icon.svg'), icon);
      writeFileSync(join(directory, 'references/guide.txt'), 'Reference notes.\n');
      writeFileSync(join(directory, 'scripts/inspect.sh'), '#!/bin/sh\nprintf inspection\n', {mode: 0o755});
      return directory;
    };
    const globalOriginal = seed(join(user, 'team'), 'global-guide', 'Original global guide');
    const localOriginal = seed(local, 'local-guide', 'Original workspace guide');
    const globalShadow = seed(user, 'shadow-guide', 'Global shadow definition');
    const localShadow = seed(local, 'shadow-guide', 'Workspace shadow definition');
    writeFileSync(fixture.settings, readFileSync(fixture.settings, 'utf8') + '\n[agent]\nskills = "all"\n');

    await routeWorkspaceHost(page, fixture, undefined, request => {
      if (!deletingGlobal || catalogBeforeSourceRefresh || !request.url().endsWith('/configuration')) return;
      const body = request.postDataJSON();
      if (body.operation?.expected_directory === fixture.workspaceA && body.operation.kind === 'read') {
        catalogBeforeSourceRefresh = new Set(wire.requests.filter(row => row.method === 'skills/list').map(row => row.id));
      }
    });
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await expect(page).toHaveTitle(/rustX/);
    const skills = await openResourceModule(page, 'skills', 'Workspace A');
    const global = skills.getByRole('group', {name: 'Available from Global', exact: true});
    const installed = skills.getByRole('group', {name: 'Installed here', exact: true});
    const card = (group: Locator, name: string) => group.getByRole('listitem', {name, exact: true});
    const action = async (row: Locator, name: string) => {
      const menuButton = row.getByRole('button', {name: /^Actions for /});
      const item = page.getByRole('menuitem', {name, exact: true});
      for (let attempt = 0; attempt < 3; attempt += 1) {
        if (await menuButton.getAttribute('aria-expanded') !== 'true') {
          await menuButton.click({timeout: 8_000});
        }
        await item.click({timeout: 8_000});
        // An observation-driven card refresh can swap the open menu mid-click:
        // the click lands on the stale node, the item never fires and the menu
        // stays open. Only a menu that actually closed proves the item ran.
        try { await item.waitFor({state: 'hidden', timeout: 2_000}); return; }
        catch { /* menu still open — retry */ }
      }
      throw new Error(`menuitem '${name}' never fired`);
    };
    const transfer = async (row: Locator, name: string, operation: 'Copy' | 'Move') => {
      await action(row, name);
      const dialog = page.getByRole('dialog', {name: `${operation} resource`, exact: true});
      // The stale-revision write must not run until this dialog is actually open.
      try {
        await expect(dialog).toBeVisible();
      } catch (error) {
        const menus = page.getByRole('menu', {exact: true});
        const dump = {
          menus: await menus.count(),
          menuitems: await page.getByRole('menuitem').count(),
          dialogs: await page.getByRole('dialog').count(),
          lifecycle: await page.locator('[data-resource-module]').getAttribute('data-lifecycle'),
          openMenuItems: await menus.first().getByRole('menuitem').allTextContents().catch(() => []),
          pageErrors: errors,
        };
        console.log(`[resources-transfer] ${operation} "${name}" dialog missing: ${JSON.stringify(dump)}`);
        throw error;
      }
      return dialog;
    };
    const submit = async (dialog: Locator, operation: 'Copy' | 'Move') => {
      await dialog.getByRole('button', {name: operation, exact: true}).click();
      await expect(dialog).toHaveCount(0);
    };
    const checkPackage = (from: string, to: string) => {
      for (const file of ['agents/openai.yaml', 'assets/icon.svg', 'references/guide.txt', 'scripts/inspect.sh']) {
        expect(readFileSync(join(to, file))).toEqual(readFileSync(join(from, file)));
      }
      expect(statSync(join(to, 'references/empty')).isDirectory()).toBe(true);
      expect(statSync(join(to, 'scripts/inspect.sh')).mode & 0o111).toBe(0o111);
    };

    const globalGuide = card(global, 'global-guide');
    const localGuide = card(installed, 'local-guide');
    await expect(globalGuide.getByRole('switch')).toBeChecked();
    await expect(localGuide.getByRole('switch')).toBeChecked();
    const copyToWorkspace = await transfer(globalGuide, 'Copy to Workspace', 'Copy');
    await expect(copyToWorkspace.getByLabel('Destination name')).toHaveValue('global-guide-copy');
    await copyToWorkspace.getByLabel('Destination name').fill('shadow-guide');
    await expect(copyToWorkspace.getByRole('button', {name: 'Copy', exact: true})).toBeDisabled();
    await copyToWorkspace.getByLabel('Destination name').fill('global-guide-copy');
    await submit(copyToWorkspace, 'Copy');
    const workspaceCopy = card(installed, 'global-guide-copy');
    await expect(workspaceCopy.getByRole('switch')).not.toBeChecked();
    const workspaceCopyPath = join(local, 'global-guide-copy');
    checkPackage(globalOriginal, workspaceCopyPath);
    const rewritten = readFileSync(join(workspaceCopyPath, 'SKILL.md'), 'utf8');
    expect(rewritten).toContain('name: global-guide-copy');
    expect(rewritten).toContain('rustx-default-disabled: true');
    expect(rewritten.endsWith(body)).toBe(true);

    await submit(await transfer(localGuide, 'Copy to Global', 'Copy'), 'Copy');
    const globalCopy = card(global, 'local-guide-copy');
    await expect(globalCopy.getByRole('switch')).not.toBeChecked();
    checkPackage(localOriginal, join(user, 'local-guide-copy'));
    expect(readFileSync(fixture.settings, 'utf8')).toContain('skills = "all"');

    const moveToWorkspace = await transfer(globalGuide, 'Move to Workspace', 'Move');
    const globalMarker = join(globalOriginal, 'SKILL.md');
    const configuration = '**/product-host/configuration';
    let staleMoves = 0;
    const changeSourceAfterSubmit = async (route: Route) => {
      const operation = route.request().postDataJSON()?.operation;
      if (operation?.kind === 'transfer' && operation.mutation?.operation === 'move'
          && operation.mutation.resource?.source === 'global-guide') {
        expect(++staleMoves).toBe(1);
        writeFileSync(globalMarker, readFileSync(globalMarker, 'utf8') + '\r\nUpdated outside the editor.\r\n');
      }
      await route.fallback();
    };
    // Let the browser submit its captured revision, then change the actual
    // source before the Product Host receives that request.
    await page.route(configuration, changeSourceAfterSubmit);
    const conflict = skills.getByRole('alert').filter({hasText: 'The source changed.'});
    try {
      await moveToWorkspace.getByRole('button', {name: 'Move', exact: true}).click();
      await expect(conflict).toContainText('global-guide');
      await expect(conflict).toContainText('reopen the transfer');
      await expect(conflict).toContainText('Move from Global to global-guide in Workspace A.');
      await expect(moveToWorkspace).toHaveCount(0);
      expect(staleMoves).toBe(1);
      expect(existsSync(globalOriginal)).toBe(true);
      expect(existsSync(join(local, 'global-guide'))).toBe(false);
    } finally {
      await page.unroute(configuration, changeSourceAfterSubmit);
    }
    await conflict.getByRole('button', {name: 'Close', exact: true}).click();
    await expect(conflict).toHaveCount(0);
    const globalText = readFileSync(globalMarker);
    await expect(globalGuide.getByRole('switch')).toBeChecked();
    await submit(await transfer(globalGuide, 'Move to Workspace', 'Move'), 'Move');
    await expect(card(installed, 'global-guide')).toBeVisible();
    expect(existsSync(globalOriginal)).toBe(false);
    expect(readFileSync(join(local, 'global-guide/SKILL.md'))).toEqual(globalText);
    expect(readFileSync(join(local, 'global-guide/assets/icon.svg'), 'utf8')).toBe(icon);

    const localText = readFileSync(join(localOriginal, 'SKILL.md'));
    await submit(await transfer(localGuide, 'Move to Global', 'Move'), 'Move');
    await expect(card(global, 'local-guide')).toBeVisible();
    expect(existsSync(localOriginal)).toBe(false);
    expect(readFileSync(join(user, 'local-guide/SKILL.md'))).toEqual(localText);
    expect(readFileSync(join(user, 'local-guide/assets/icon.svg'), 'utf8')).toBe(icon);

    // The post-transfer source read and its catalog must settle before an
    // all→exact toggle. The switch stays disabled until both are ready.
    await expect(workspaceCopy.getByRole('switch')).toBeEnabled();
    await workspaceCopy.getByRole('switch').click();
    await expect(workspaceCopy.getByRole('switch')).toBeChecked();
    await expect(globalCopy.getByRole('switch')).not.toBeChecked();

    await page.setViewportSize({width: 390, height: 850});
    const deleteDialog = page.getByRole('dialog', {name: 'Delete skill?', exact: true});
    await action(card(global, 'shadow-guide'), 'Delete');
    await expect(deleteDialog).toContainText(globalShadow);
    await captureEvidence(deleteDialog, 'skill-delete-global-mobile');
    await deleteDialog.getByRole('button', {name: 'Cancel', exact: true}).click();
    expect(existsSync(globalShadow)).toBe(true);
    await action(card(global, 'shadow-guide'), 'Delete');
    deletingGlobal = true;
    await deleteDialog.getByRole('button', {name: 'Delete', exact: true}).click();
    await expect(card(global, 'shadow-guide')).toHaveCount(0);
    // Deletion rescans the catalogs immediately and again when the source read
    // settles. Wait for the workspace catalog requested after that real Host
    // response; the first rescan can remove the Global card before the source
    // read starts the second, disabling an already opened Delete menu mid-click.
    await expect.poll(() => wire.responses.some(reply => {
      const request = wire.requests.find(row => row.id === reply.id);
      return catalogBeforeSourceRefresh && !catalogBeforeSourceRefresh.has(reply.id)
        && request?.method === 'skills/list' && request.params.target.kind === 'workspace'
        && request.params.target.directory === fixture.workspaceA && reply.result?.type === 'skills';
    })).toBe(true);
    expect(existsSync(globalShadow)).toBe(false);
    expect(existsSync(localShadow)).toBe(true);
    await action(workspaceCopy, 'Delete');
    await expect(deleteDialog).toContainText('Workspace A');
    await deleteDialog.getByRole('button', {name: 'Delete', exact: true}).click();
    await expect(workspaceCopy).toHaveCount(0);
    await expect.poll(() => existsSync(workspaceCopyPath)).toBe(false);
    await expect(page.locator('vite-error-overlay')).toHaveCount(0);
    expect(errors).toEqual([]);
  } finally { await fixture.stop(false); }
});

for(const width of [1440,390]) test(`independent resources have exact global and workspace toggles, and read-only skills at ${width}px`,async({page})=>{
 const f=await startDogfood();
 const wire=await wireProbe(page);
 const catalogReads: string[] = [];
 page.on('request', request => {
   if (request.method() !== 'POST' || !request.url().endsWith('/product-host/workflow')) return;
   const operation = request.postDataJSON()?.operation;
   if (operation?.kind === 'tool_catalog') catalogReads.push(operation.source);
 });
 const errors:string[]=[];
 page.on('pageerror',error=>errors.push(error.message));
 page.on('console',event=>{if(['error','warning'].includes(event.type()))errors.push(event.text());});
 try {
  const userRoot=join(f.directory,'home/rustx/.agents');
  const workspaceRoot=join(f.workspaceA,'.agents');
  const toolCatalog = () => ({ tools: [{ name: 'render_image', description: 'Produce a deterministic one-pixel PNG', inputSchema: { type: 'object', properties: {} } }] });
  const globalMcpUrl = await f.serveMcpCatalog(toolCatalog);
  const longDescription = 'Describe the image and its context, including framing, orientation, lighting, and relevant accessibility details. '.repeat(5).trim();
  const localMcpUrl = await f.serveMcpCatalog(() => ({ tools: [...toolCatalog().tools, { name: 'describe_image', description: longDescription, inputSchema: { type: 'object', properties: {} } }] }));
  const workflow=readFileSync(new URL('../../../examples/local-runtime/workflow-templates/.agents/workflows/typed_agent.yaml',import.meta.url));
  for(const [root,prefix] of [[userRoot,'global'],[workspaceRoot,'local']]) {
   const skill = join(root,'skills','team',`${prefix}-guide`);
   mkdirSync(join(root,'agents'),{recursive:true});mkdirSync(skill,{recursive:true});
   mkdirSync(join(root,'workflows'),{recursive:true});
   writeFileSync(join(root,'workflows',`${prefix}_flow.yaml`),workflow);
   writeFileSync(join(root,'agents',`${prefix}-reviewer.toml`),`description = "${prefix} reviewer"\ninstructions = "Review carefully."\n`);
   const skillFile=join(skill,'SKILL.md');
   writeFileSync(skillFile,`---\nname: ${prefix}-guide\ndescription: A ${prefix} skill for reviewing changes.\n---\n# ${prefix} guide\n${prefix} guide instructions.\n`);
   const url = prefix === 'global' ? globalMcpUrl : localMcpUrl;
   writeFileSync(join(root,'mcp.toml'),`[mcp_servers.${prefix}-server]\ntype = "http"\nurl = "${url}"\n`);
  }
  const linkedSkill = join(userRoot, 'skills', 'inspect-guide');
  mkdirSync(linkedSkill);
  const linkedInstructions = join(f.directory, 'inspect-guide.md');
  writeFileSync(linkedInstructions, '---\nname: inspect-guide\ndescription: A linked guide.\n---\n# Linked guide\nLinked guide instructions.\n');
  symlinkSync(linkedInstructions, join(linkedSkill, 'SKILL.md'));
  const localMcp = join(workspaceRoot, 'mcp.toml');
  writeFileSync(localMcp, readFileSync(localMcp, 'utf8') + '\n[mcp_servers.offline-server]\ntype = "stdio"\ncommand = "/missing-mcp-fixture"\n');
  const projectSkills=join(workspaceRoot,'skills');
  mkdirSync(projectSkills,{recursive:true});
  writeFileSync(join(projectSkills,'manual.md'),'---\nname: manual-guide\ndescription: Manual skill.\ndisable-model-invocation: true\n---\n# Manual\nInstructions in a standalone file.');
  // Descriptions beyond the native 32-item page must remain discoverable.
  for(let index=0;index<34;index++) {
   const name=`catalog-${String(index).padStart(2,'0')}`,directory=join(userRoot,'skills',name);
   mkdirSync(directory,{recursive:true});
   writeFileSync(join(directory,'SKILL.md'),`---\nname: ${name}\ndescription: Catalog entry ${index}.\n---\n# ${name}\nInstructions.\n`);
  }
  writeFileSync(f.settings,readFileSync(f.settings,'utf8')+'\n[agent]\nskills = ["global-guide"]\nagents = ["global-reviewer"]\n');
  await page.setViewportSize({width,height:1000});await page.emulateMedia({colorScheme:width === 390 ? 'dark' : 'light',reducedMotion:'reduce'});
  await routeWorkspaceHost(page,f);await page.goto('/');await connectRemote(page,f.endpoint,f.token);
  const draft=page.getByRole('textbox',{name:'Message',exact:true});await draft.fill('Keep my conversation draft');
  await page.getByRole('button',{name:'Skills',exact:true}).click();
  const skills=page.getByRole('region',{name:'Skills',exact:true});
  await skills.getByRole('tab',{name:'Global',exact:true}).click();
  await expect(skills.getByRole('heading',{name:'Skills',exact:true})).toBeVisible();
  await skills.getByRole('searchbox').fill('catalog-33');
  await expect(skills.getByRole('listitem',{name:'catalog-33',exact:true})).toContainText('Catalog entry 33.');
  await skills.getByRole('searchbox').fill('guide');
  const globalSkill=skills.getByRole('listitem',{name:'global-guide',exact:true});
  await expect(globalSkill).toContainText('A global skill for reviewing changes.');
  await expect(globalSkill).not.toContainText('SKILL.md');
  await expect(globalSkill.getByRole('switch')).toBeChecked();
  await skills.getByRole('button',{name:'inspect-guide',exact:true}).click();
  // Read-only instructions render as an in-page detail inside the Skills
  // region: no dialog, no editable fields, '← Skills' returns to the list.
  const detail=skills;
  await expect(detail.getByRole('heading',{name:'inspect-guide',exact:true})).toBeVisible();
  await expect(detail).toContainText('Linked guide instructions.');
  await expect(detail.getByRole('heading',{name:/^name:/})).toHaveCount(0);
  await expect(detail).toContainText('SKILL.md');
  await expect(detail.getByRole('textbox')).toHaveCount(0);await expect(detail.locator('.cm-editor')).toHaveCount(0);
  await expect(detail.getByRole('button',{name:'Save',exact:true})).toHaveCount(0);
  await captureEvidence(detail,`skill-read-only-${width}`);
  await detail.getByRole('button',{name:'Skills',exact:true}).click();
  await expect(globalSkill).toBeVisible();
  await workspace(page,skills);
  const manual=skills.getByRole('listitem',{name:'manual-guide',exact:true});
  await expect(manual).toContainText('Manual skill.');
  await expect(manual.getByRole('switch')).toHaveCount(0);
  await manual.getByRole('button',{name:'manual-guide',exact:true}).click();
  await expect(skills.getByRole('heading',{name:'manual-guide',exact:true})).toBeVisible();
  await expect(skills).toContainText('Instructions in a standalone file.');
  await skills.getByRole('button',{name:'Skills',exact:true}).click();
  const inheritedSkill=skills.getByRole('listitem',{name:'global-guide',exact:true});
  await expect(inheritedSkill.getByRole('switch')).toBeChecked();
  await inheritedSkill.getByRole('switch').click();
  const workspaceSettings=join(f.workspaceA,'rustx.toml');
  const workspaceDocument=()=>existsSync(workspaceSettings)?readFileSync(workspaceSettings,'utf8'):'';
  await expect.poll(workspaceDocument).toContain('skills = []');
  await expect(inheritedSkill.getByRole('switch')).not.toBeChecked();
  const localSkill=skills.getByRole('listitem',{name:'local-guide',exact:true});
  await expect(localSkill.getByRole('switch')).toBeEnabled();await localSkill.getByRole('switch').click();
  await expect.poll(workspaceDocument).toContain('skills = ["local-guide"]');
  expect(readFileSync(f.settings,'utf8')).toContain('skills = ["global-guide"]');
  await expect(localSkill.getByRole('switch')).toBeEnabled();
  await checkCatalogView(skills, localSkill);
  await captureEvidence(skills,`workspace-skills-${width}`);
  await skills.getByRole('tab',{name:'Global',exact:true}).click();
  await expect(globalSkill.getByRole('switch')).toBeChecked();

  const chooseSkillAccess = async (option: string) => {
    const policy = skills.getByRole('combobox', { name: /Skill access$/ });
    await expect(policy).toBeEnabled();
    await policy.click();
    await page.getByRole('option', { name: option, exact: true }).click();
    await expect(policy).toBeEnabled();
  };
  await skills.getByRole('tab', { name: 'Workspace', exact: true }).click();
  await chooseSkillAccess('Use global settings');
  await expect.poll(workspaceDocument).not.toContain('skills =');
  await expect(inheritedSkill.getByRole('switch')).toBeChecked();
  await skills.getByRole('tab', { name: 'Global', exact: true }).click();
  await chooseSkillAccess('None');
  await expect.poll(() => readFileSync(f.settings, 'utf8')).toContain('skills = []');
  await skills.getByRole('tab', { name: 'Workspace', exact: true }).click();
  await expect(skills.getByRole('combobox', { name: /Skill access$/ })).toContainText('Use global settings');
  await expect(inheritedSkill.getByRole('switch')).not.toBeChecked();
  await chooseSkillAccess('None');
  await expect.poll(workspaceDocument).toContain('skills = []');
  await chooseSkillAccess('Use global settings');
  await expect.poll(workspaceDocument).not.toContain('skills =');
  await skills.getByRole('tab', { name: 'Global', exact: true }).click();
  await chooseSkillAccess('All skills, including newly discovered');
  await expect.poll(() => readFileSync(f.settings, 'utf8')).toContain('skills = "all"');
  const newSkill = join(userRoot, 'skills', 'new-guide');
  mkdirSync(newSkill);
  writeFileSync(join(newSkill, 'SKILL.md'), '---\nname: new-guide\ndescription: Newly discovered skill.\n---\nUse this new skill.\n');
  await skills.getByRole('button', { name: 'Refresh', exact: true }).click();
  await expect(skills.getByRole('listitem', { name: 'new-guide', exact: true }).getByRole('switch')).toBeChecked();
  await captureEvidence(skills, `skill-selection-policy-${width}`);

  await page.getByRole('button',{name:'Manage subagents',exact:true}).click();
  const agents=page.getByRole('region',{name:'Subagents',exact:true});
  await agents.getByRole('tab',{name:'Global',exact:true}).click();
  const globalAgent=agents.getByRole('listitem',{name:'global-reviewer',exact:true});
  await expect(globalAgent.getByRole('switch')).toBeChecked();await globalAgent.getByRole('switch').click();
  await expect.poll(()=>readFileSync(f.settings,'utf8')).toContain('agents = []');
  const naming = await newSubagent(agents, 'Invalid Name');
  const saveNew = agents.getByRole('button', { name: 'Save', exact: true });
  // The footer's Save is enabled by any staged draft; invalid names are
  // vetoed at save time, so the form's own messages are the gate.
  await expect(naming.getByText('Start with a lowercase letter')).toBeVisible();
  await naming.getByLabel('Name', { exact: true }).fill('global-reviewer');
  await expect(naming.getByText('This name already exists.')).toBeVisible();
  await naming.getByLabel('Name', { exact: true }).fill('auditor');
  await expect(saveNew).toBeInViewport({ ratio: 1 });
  await naming.getByLabel('Description', { exact: true }).fill('Reviews code');
  await naming.getByLabel('System prompt', { exact: true }).fill('Check the changes carefully.');
  await captureEvidence(agents, `subagent-profile-${width}`);
  await agents.getByRole('button', { name: 'Configuration scope', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Workspace A', exact: true }).click();
  await expect(naming.getByLabel('Name', { exact: true })).toHaveValue('auditor');
  await expect(naming.getByLabel('System prompt', { exact: true })).toHaveValue('Check the changes carefully.');
  const profileTab = naming.getByRole('tab', { name: 'Profile', exact: true });
  await expect(profileTab).toHaveAttribute('aria-selected', 'true');
  await expect(naming.getByRole('tabpanel', { name: 'Tools & skills', exact: true })).toBeHidden();
  await profileTab.press('ArrowRight');
  const capabilityTab = naming.getByRole('tab', { name: 'Tools & skills', exact: true });
  await expect(capabilityTab).toBeFocused();
  await expect(capabilityTab).toHaveAttribute('aria-selected', 'false');
  expect(catalogReads).toEqual([]);
  await capabilityTab.press('Enter');
  await expect(capabilityTab).toHaveAttribute('aria-selected', 'true');
  await selectCossOption(naming.getByRole('combobox', { name: 'Exposure for read', exact: true }), 'direct');
  const draftMcp = naming.getByRole('group', { name: 'MCP tools', exact: true });
  await expect(naming.getByRole('group', { name: 'Workflows', exact: true })).toHaveCount(0);
  expect(catalogReads).toEqual([]);
  const localTools = draftMcp.getByRole('region', { name: 'Workspace' });
  const serverCard = localTools.getByRole('region', { name: 'local-server', exact: true });
  await serverCard.getByRole('button', { name: 'Tool selection for local-server' }).click();
  await serverCard.getByRole('button', { name: 'Load tool catalog' }).click();
  await selectCossOption(serverCard.getByRole('combobox', { name: 'Selection', exact: true }), 'exact');
  await serverCard.getByRole('checkbox', { name: 'render_image' }).check();
  expect(catalogReads).toEqual(['local-server']);
  await expect(serverCard.getByRole('button', { name: 'Tool selection for local-server' })).toContainText('1 selected');
  const details = serverCard.getByRole('button', { name: 'Description for describe_image', exact: true });
  const description = serverCard.getByText(/^Describe the image and its context/);
  const descriptionHeight = () => description.evaluate(element => element.getBoundingClientRect().height);
  await expect(details).toHaveAttribute('aria-expanded', 'false');
  expect(await descriptionHeight()).toBeLessThan(20);
  await details.press('Enter');
  await expect(details).toHaveAttribute('aria-expanded', 'true');
  expect(await descriptionHeight()).toBeGreaterThan(34);
  await expect(serverCard.getByRole('checkbox', { name: 'describe_image' })).not.toBeChecked();
  await expect(serverCard.getByRole('checkbox', { name: 'render_image' })).toBeChecked();
  await details.press('Enter');
  await expect(details).toHaveAttribute('aria-expanded', 'false');
  await choose(serverCard, 'Selection', 'All tools');
  await expect(serverCard).toContainText('All tools the server reports now and any it adds later.');
  await selectCossOption(serverCard.getByRole('combobox', { name: 'Selection', exact: true }), 'exact');
  await serverCard.getByRole('checkbox', { name: 'render_image' }).check();
  await selectCossOption(serverCard.getByRole('combobox', { name: 'auditor exposure for local-server', exact: true }), 'code_mode');
  // The checkbox stays selected because the last exact name is retained.
  await serverCard.getByRole('checkbox', { name: 'render_image' }).click();
  await expect(serverCard.getByRole('combobox', { name: 'auditor exposure for local-server' })).toHaveText('Disabled');
  await expect(serverCard.getByRole('checkbox', { name: 'render_image' })).toBeChecked();
  const offline = localTools.getByRole('region', { name: 'offline-server', exact: true });
  await offline.getByRole('button', { name: 'Tool selection for offline-server' }).click();
  await offline.getByRole('button', { name: 'Load tool catalog' }).click();
  await expect(offline.getByRole('status')).toHaveText('Could not discover tools.');
  await expect(offline.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
  await captureEvidence(naming.getByRole('region', { name: 'Available tools', exact: true }), `subagent-tools-${width}`);
  await captureEvidence(draftMcp, `subagent-mcp-${width}`);
  const draftSkills = naming.getByRole('group', { name: 'Skills', exact: true });
  await expect(draftSkills.getByRole('region', { name: 'Global' }).getByRole('checkbox', { name: 'catalog-33' })).toBeVisible();
  await draftSkills.getByRole('region', { name: 'Workspace' }).getByRole('checkbox', { name: 'local-guide' }).check();
  await expect(draftSkills.getByRole('checkbox', { name: 'manual-guide' })).toHaveCount(0);
  await agents.getByRole('button', { name: 'Configuration scope', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Global', exact: true }).click();
  await naming.getByRole('tab', { name: 'Profile', exact: true }).click();
  await expect(naming.getByLabel('Description', { exact: true })).toHaveValue('Reviews code');
  await capabilityTab.click();
  await expect(naming.getByRole('combobox', { name: 'Exposure for read', exact: true })).toHaveAttribute('data-value', 'direct');
  await expect(draftMcp.getByRole('region', { name: 'Workspace' })).toHaveCount(0);
  const globalServer = draftMcp.getByRole('region', { name: 'global-server', exact: true });
  await globalServer.getByRole('button', { name: 'Tool selection for global-server' }).click();
  await globalServer.getByRole('button', { name: 'Load tool catalog' }).click();
  await selectCossOption(globalServer.getByRole('combobox', { name: 'Selection', exact: true }), 'exact');
  await globalServer.getByRole('checkbox', { name: 'render_image' }).check();
  await selectCossOption(globalServer.getByRole('combobox', { name: 'auditor exposure for global-server', exact: true }), 'code_mode');
  await choose(globalServer, 'Exposure for render_image', 'Direct');
  await expect(draftSkills.getByRole('region', { name: 'Workspace' })).toHaveCount(0);
  const filter = draftSkills.getByRole('searchbox', { name: 'Filter options in Global' });
  await filter.fill('reviewing changes');
  await draftSkills.getByRole('checkbox', { name: 'global-guide' }).check();
  await filter.fill('entry 33');
  await expect(draftSkills.getByRole('checkbox', { name: 'global-guide' })).toHaveCount(0);
  await filter.press('Enter');
  await expect(naming).toBeVisible();
  await expect(draftSkills.getByRole('checkbox', { name: 'catalog-33' })).toBeVisible();
  await expect(saveNew).toBeInViewport({ ratio: 1 });
  await filter.fill('global-guide');
  await expect(draftSkills.getByRole('checkbox', { name: 'global-guide' })).toBeChecked();
  await naming.getByRole('tab', { name: 'Advanced', exact: true }).click();
  await expect(naming.getByRole('heading', { name: 'Advanced options' })).toBeVisible();
  const timeout = naming.getByLabel('Task timeout (seconds)');
  await timeout.fill('0');
  await naming.getByRole('tab', { name: 'Profile', exact: true }).click();
  await saveNew.click();
  await expect(timeout).toBeVisible();
  expect(existsSync(join(userRoot, 'agents/auditor.toml'))).toBe(false);
  await timeout.fill('1.001');
  await naming.getByRole('tab', { name: 'Profile', exact: true }).click();
  const guidance = naming.getByRole('switch', { name: 'Include AGENTS.md' });
  await expect(guidance).toBeChecked();
  await guidance.click();
  await expect(guidance).not.toBeChecked();
  expect(await naming.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await captureEvidence(agents, `new-subagent-${width}`);
  await saveNew.click();
  // A committed save returns the editor to the catalog by itself once the
  // write observation lands; the spec waits for that rather than the
  // breadcrumb, whose transient dirty state would ask to discard.
  await expect(agents.getByRole('button', { name: 'auditor', exact: true })).toBeVisible();
  const savedAgent=readFileSync(join(userRoot,'agents/auditor.toml'),'utf8');
  expect(savedAgent).toMatch(/timeout_seconds\s*=\s*1\.001\b/);
  expect(savedAgent).toContain('Check the changes carefully.');
  expect(savedAgent).toContain('[tools.native]');
  expect(savedAgent).toContain('read = "direct"');
  expect(savedAgent).toContain('[tools.sources.global-server]');
  expect(savedAgent).toContain('exposure = "code_mode"');
  expect(savedAgent).toContain('selection = ["render_image"]');
  expect(savedAgent).toContain('[tools.sources.global-server.tool_exposure]');
  expect(savedAgent).toContain('render_image = "direct"');
  expect(savedAgent).not.toContain('workflows =');
  expect(savedAgent).not.toContain('global_flow');
  expect(savedAgent).toContain('skills = ["global-guide"]');
  expect(savedAgent).not.toContain('local-guide');
  expect(savedAgent).toContain("inherit = false");
  expect(savedAgent).not.toContain('local-server');
  expect(savedAgent).not.toContain('local_flow');
  await agents.getByRole('button', { name: 'auditor', exact: true }).click();
  const editor = agents.getByRole('form', { name: 'Agent auditor', exact: true });
  await expect(editor.getByLabel('Name', { exact: true })).toHaveAttribute('readonly', '');
  await editor.getByLabel('Description', { exact: true }).fill('Unsaved description');
  await agents.getByRole('button', { name: 'Cancel', exact: true }).click();
  // Page-level Cancel discards the staged edit; the detail view stays open and
  // the breadcrumb is the way back to the catalog.
  await agents.getByRole('button', { name: 'Subagents', exact: true }).click();
  await agents.getByRole('button', { name: 'auditor', exact: true }).click();
  await expect(editor.getByLabel('Description', { exact: true })).toHaveValue('Reviews code');
  await editor.getByRole('tab', { name: 'Tools & skills', exact: true }).click();
  await editor.getByRole('button', { name: 'Tool selection for global-server' }).click();
  await expect(editor.getByRole('combobox', { name: 'auditor exposure for global-server' })).toHaveText('Code Mode');
  await expect(editor.getByRole('combobox', { name: 'Exposure for render_image' })).toHaveText('Direct');
  await expect(editor.getByRole('group', { name: 'MCP tools', exact: true }).getByRole('checkbox', { name: 'render_image' })).toBeChecked();
  await expect(editor.getByRole('group', { name: 'Skills', exact: true }).getByRole('checkbox', { name: 'global-guide' })).toBeChecked();
  await captureEvidence(agents, `edit-subagent-${width}`);
  // A clean editor reports nothing to discard: Cancel is already disabled.
  await agents.getByRole('button', { name: 'Subagents', exact: true }).click();
  await agents.getByRole('button', { name: 'New subagent', exact: true }).click();
  await expect(naming.getByLabel('Name', { exact: true })).toHaveValue('');
  // The fresh editor holds no staged edit, so Cancel is disabled; the
  // breadcrumb returns to the catalog.
  await agents.getByRole('button', { name: 'Subagents', exact: true }).click();
  await agents.getByRole('listitem',{name:'auditor',exact:true}).getByRole('switch').click();
  await expect.poll(()=>readFileSync(f.settings,'utf8')).toContain('agents = ["auditor"]');
  await workspace(page,agents);
  await agents.getByRole('listitem',{name:'global-reviewer',exact:true}).getByRole('switch').click();
  await expect.poll(workspaceDocument).toContain('global-reviewer');
  expect(readFileSync(f.settings,'utf8')).toContain('agents = ["auditor"]');
  await expect(agents.getByRole('listitem',{name:'global-reviewer',exact:true}).getByRole('switch')).toBeEnabled();
  // The card/table view switcher is gone: the catalog is the single card
  // list, and the inherited definition still shows its badge and switch.
  const inheritedRow = agents.getByRole('listitem', { name: 'global-reviewer', exact: true });
  await expect(inheritedRow.getByRole('switch')).toBeChecked();
  await expect(inheritedRow.getByText('Inherit default', { exact: true })).toBeVisible();
  expect(await agents.locator(':scope > div').evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await captureEvidence(agents, `workspace-subagents-${width}`);
  await inheritedRow.getByRole('button', { name: 'global-reviewer', exact: true }).click();
  await expect(agents.getByRole('form', { name: 'Agent global-reviewer' })).toBeVisible();
  await agents.getByRole('button', { name: 'Subagents', exact: true }).click();

  await page.getByRole('button',{name:'MCP servers',exact:true}).click();
  const mcp=page.getByRole('region',{name:'MCP servers',exact:true});
  await mcp.getByRole('tab',{name:'Global',exact:true}).click();
  const server=mcp.getByRole('listitem',{name:'global-server',exact:true});
  const exposure = 'Root Agent exposure for global-server';
  await expect(server.getByRole('combobox', { name: exposure })).toHaveText('Disabled');
  await selectCossOption(server.getByRole('combobox', { name: exposure, exact: true }), 'code_mode');
  await expect.poll(() => readFileSync(f.settings, 'utf8')).toContain('[agent.tools.sources.global-server]');
  await workspace(page,mcp);
  const inheritedServer=mcp.getByRole('listitem',{name:'global-server',exact:true});
  await expect(inheritedServer.getByText('Follows Global policy', { exact: false })).toBeVisible();
  await expect(inheritedServer.getByRole('combobox', { name: exposure })).toHaveText('Code Mode');
  await selectCossOption(inheritedServer.getByRole('combobox', { name: exposure, exact: true }), 'disabled');
  await expect.poll(workspaceDocument).toContain('exposure = "disabled"');
  await inheritedServer.getByRole('button', { name: 'Use Global policy' }).click();
  await expect.poll(workspaceDocument).not.toContain('[agent.tools.sources.global-server]');
  await expect(inheritedServer.getByRole('combobox', { name: exposure })).toHaveText('Code Mode');
  expect(readFileSync(f.settings,'utf8')).toContain('exposure = "code_mode"');
  await checkCatalogView(mcp, inheritedServer);
  await captureEvidence(mcp,`workspace-mcp-${width}`);
  const localDefinition = readFileSync(join(workspaceRoot, 'mcp.toml'), 'utf8');
  await editMcpConnection(inheritedServer, 'global-server');
  const serverUrl = mcp.getByLabel('URL', { exact: true });
  await expect(serverUrl).toBeEnabled();
  await expect(serverUrl).toHaveValue(globalMcpUrl);
  await expect(mcp.getByRole('button', { name: 'JSON', exact: true })).toBeEnabled();
  const replacementUrl = await f.serveMcpCatalog(toolCatalog);
  await serverUrl.fill(replacementUrl);
  await mcp.getByRole('button', { name: 'Save', exact: true }).click();
  await expect(inheritedServer).toBeVisible();
  expect(readFileSync(join(userRoot, 'mcp.toml'), 'utf8')).toContain(`url = "${replacementUrl}"`);
  expect(readFileSync(join(workspaceRoot, 'mcp.toml'), 'utf8')).toBe(localDefinition);
  const accessibility=await new AxeBuilder({page}).include('[data-resource-module="mcp"]').withTags(['wcag2a','wcag2aa','wcag21aa']).analyze();
  expect(accessibility.violations.filter(row=>['serious','critical'].includes(row.impact??'')).map(row=>row.id)).toEqual([]);
  // Returning to a module resumes its own scope, independently of Settings.
  await page.getByRole('button',{name:'Skills',exact:true}).click();
  await expect(skills.getByRole('tab',{name:'Global',exact:true})).toHaveAttribute('aria-selected','true');
  await page.getByRole('button',{name:'Settings',exact:true}).click();
  const settings=page.getByRole('region',{name:'Settings',exact:true});
  for(const name of ['MCP servers','Skills','Subagents'])await expect(settings.getByRole('tab',{name,exact:true})).toHaveCount(0);
  await openSettingsPage(page,'Tools & Permissions');
  await expect(settings.getByRole('form',{name:'Available skills',exact:true})).toHaveCount(0);
  await expect(settings.getByRole('form',{name:'Delegated agents',exact:true})).toHaveCount(0);
  await returnHome(page);await expect(draft).toHaveValue('Keep my conversation draft');
  expect(wire.requests.filter(request=>request.method==='thread/start')).toHaveLength(0);
  expect(errors).toEqual([]);
 } catch(error) {
  await test.info().attach('native-diagnostics',{body:JSON.stringify(f.diagnostics()),contentType:'application/json'});throw error;
 } finally {await f.stop(false);}
});

test('Workspace cards edit Global resources and transfer definitions in both directions', async ({ page }) => {
  const fixture = await startDogfood();
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
  try {
    const user = join(fixture.directory, 'home/rustx/.agents');
    const local = join(fixture.workspaceA, '.agents');
    for (const root of [user, local]) {
      mkdirSync(join(root, 'workflows'), { recursive: true });
      mkdirSync(join(root, 'agents'), { recursive: true });
    }
    const flow = JSON.stringify({
      description: 'A portable workflow',
      block: { input: { type: 'object', properties: {}, additionalProperties: false }, nodes: { start: { type: 'start' }, done: { type: 'return', outputs: [] } }, edges: [{ from: 'start', to: 'done' }] },
    });
    writeFileSync(join(user, 'workflows/shared-flow.yaml'), flow);
    writeFileSync(join(local, 'workflows/local-flow.yaml'), flow);
    writeFileSync(join(user, 'agents/shared-agent.toml'), 'description = "Global profile"\ninstructions = "Review changes."\n');
    writeFileSync(join(local, 'agents/local-agent.toml'), 'description = "Workspace profile"\ninstructions = "Review changes."\n');
    writeFileSync(join(user, 'mcp.toml'), '[mcp_servers.shared-mcp]\ntype = "http"\nurl = "http://127.0.0.1:9/mcp"\n');
    writeFileSync(join(local, 'mcp.toml'), '[mcp_servers.local-mcp]\ntype = "http"\nurl = "http://127.0.0.1:9/mcp"\n');
    writeFileSync(fixture.settings, readFileSync(fixture.settings, 'utf8') + '\n[agent]\nworkflows = ["shared-flow"]\nagents = ["shared-agent"]\n[agent.tools.sources.shared-mcp]\nexposure = "direct"\nselection = "all"\n');
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await expect(page).toHaveTitle(/rustX/);

    const transfer = async (card: Locator, action: string, name: string, operation: 'Copy' | 'Move') => {
      const menuButton = card.getByRole('button', { name: /^Actions for / });
      const item = page.getByRole('menuitem', { name: action, exact: true });
      for (let attempt = 0; attempt < 3; attempt += 1) {
        if (await menuButton.getAttribute('aria-expanded') !== 'true') {
          await menuButton.click();
        }
        await item.click();
        // An observation-driven card refresh can swap the open menu mid-click;
        // a menu that stayed open means the item never fired — retry the gesture.
        try { await item.waitFor({ state: 'hidden', timeout: 2_000 }); break; }
        catch { /* menu still open — retry */ }
      }
      const dialog = page.getByRole('dialog', { name: `${operation} resource`, exact: true });
      await dialog.getByLabel('Destination name').fill(name);
      await dialog.getByRole('button', { name: operation, exact: true }).click();
      await expect(dialog).toBeHidden();
    };
    await page.getByRole('button', { name: 'Workflows', exact: true }).click();
    const workflows = page.locator('[data-workflows-level="library"]');
    await expect(workflows.getByRole('tab', { name: 'Workspace', exact: true })).toHaveAttribute('aria-selected', 'true');
    const globalFlows = workflows.getByRole('region', { name: 'Available from Global', exact: true });
    const workflowCard = (scope: Locator, name: string) => scope.getByRole('listitem').filter({ has: page.getByRole('button', { name, exact: true }) });
    const sharedFlow = workflowCard(globalFlows, 'shared-flow');
    await expect(sharedFlow.getByRole('switch')).toBeChecked();
    await sharedFlow.getByRole('button', { name: 'shared-flow', exact: true }).click();
    await expect(page.getByRole('region', { name: 'Workflow canvas' })).toBeVisible();
    await page.getByRole('button', { name: 'Back to Workflows', exact: true }).first().click();
    const workflowMenu = sharedFlow.getByRole('button', { name: 'Actions for shared-flow.yaml', exact: true });
    await workflowMenu.click();
    await page.getByRole('menuitem', { name: 'Edit info', exact: true }).click();
    const info = page.getByRole('dialog', { name: 'Edit Workflow info', exact: true });
    await info.getByRole('textbox', { name: /^Name / }).fill('shared-flow');
    await info.getByRole('textbox', { name: 'Description (optional)', exact: true }).fill('Updated Global workflow');
    await info.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(sharedFlow).toContainText('Updated Global workflow');
    const savedFlow = readFileSync(join(user, 'workflows/shared-flow.yaml'), 'utf8');
    expect(savedFlow).toContain('Updated Global workflow');
    await workflowMenu.click();
    await expect(page.getByRole('menuitem', { name: 'Copy to Workspace', exact: true })).toBeEnabled();
    await captureEvidence(page, 'workspace-global-workflows-menu');
    await page.keyboard.press('Escape');
    await transfer(sharedFlow, 'Copy to Workspace', 'shared-flow-copy', 'Copy');
    const copiedFlow = workflows.getByRole('listitem').filter({ has: page.getByRole('button', { name: 'Actions for shared-flow-copy.yaml', exact: true }) });
    await expect(copiedFlow.getByRole('switch')).not.toBeChecked();
    expect(readFileSync(join(local, 'workflows/shared-flow-copy.yaml'), 'utf8')).toBe(savedFlow);
    await transfer(workflowCard(workflows, 'local-flow'), 'Copy to Global', 'local-flow-copy', 'Copy');
    await expect(workflowCard(globalFlows, 'local-flow-copy').getByRole('switch')).not.toBeChecked();
    await transfer(workflowCard(workflows, 'local-flow'), 'Move to Global', 'local-flow', 'Move');
    await expect(workflowCard(globalFlows, 'local-flow')).toBeVisible();
    expect(existsSync(join(local, 'workflows/local-flow.yaml'))).toBe(false);

    const agents = await openResourceModule(page, 'subagents', 'Workspace A');
    const globalAgents = agents.getByRole('group', { name: 'Available from Global', exact: true });
    const sharedAgent = globalAgents.getByRole('listitem', { name: 'shared-agent', exact: true });
    await sharedAgent.getByRole('button', { name: 'shared-agent', exact: true }).click();
    const editor = agents.getByRole('form', { name: 'Agent shared-agent', exact: true });
    await editor.getByLabel('Description', { exact: true }).fill('Updated Global profile');
    await agents.getByRole('button', { name: 'Save', exact: true }).click();
    // A committed editor save returns to the catalog by itself.
    await expect(sharedAgent).toContainText('Updated Global profile');
    expect(readFileSync(join(user, 'agents/shared-agent.toml'), 'utf8')).toContain('Updated Global profile');
    await transfer(sharedAgent, 'Copy to Workspace', 'shared-agent-copy', 'Copy');
    await expect(agents.getByRole('listitem', { name: 'shared-agent-copy', exact: true }).getByRole('switch')).not.toBeChecked();
    await transfer(sharedAgent, 'Move to Workspace', 'shared-agent', 'Move');
    await expect(globalAgents.getByRole('listitem', { name: 'shared-agent', exact: true })).toHaveCount(0);
    expect(readFileSync(join(local, 'agents/shared-agent.toml'), 'utf8')).toContain('Updated Global profile');

    const mcp = await openResourceModule(page, 'mcp', 'Workspace A');
    const globalMcp = mcp.getByRole('group', { name: 'Available from Global', exact: true });
    const sharedMcp = globalMcp.getByRole('listitem', { name: 'shared-mcp', exact: true });
    await transfer(sharedMcp, 'Copy to Workspace', 'shared-mcp-copy', 'Copy');
    await expect(mcp.getByRole('listitem', { name: 'shared-mcp-copy', exact: true }).getByRole('combobox', { name: 'Root Agent exposure for shared-mcp-copy' })).toHaveText('Disabled');
    await transfer(mcp.getByRole('listitem', { name: 'local-mcp', exact: true }), 'Move to Global', 'local-mcp', 'Move');
    await expect(globalMcp.getByRole('listitem', { name: 'local-mcp', exact: true })).toBeVisible();
    expect(readFileSync(join(local, 'mcp.toml'), 'utf8')).not.toContain('[mcp_servers.local-mcp]');
    expect(readFileSync(join(user, 'mcp.toml'), 'utf8')).toContain('[mcp_servers.local-mcp]');

    await page.setViewportSize({ width: 390, height: 850 });
    await sharedMcp.getByRole('button', { name: 'Actions for shared-mcp', exact: true }).click();
    await expect(page.getByRole('menuitem', { name: 'Copy to Workspace', exact: true })).toBeVisible();
    await captureEvidence(page, 'workspace-global-mcp-menu-mobile');
    await page.getByRole('menuitem', { name: 'Copy to Workspace', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Copy resource', exact: true });
    await expect(dialog.getByLabel('Destination name')).toHaveValue('shared-mcp-copy-2');
    await dialog.getByLabel('Destination name').fill('shared-mcp-copy');
    await expect(dialog.getByRole('button', { name: 'Copy', exact: true })).toBeDisabled();
    await expect(dialog.getByRole('alert')).toContainText('already in use');
    await captureEvidence(page, 'workspace-copy-conflict-mobile');
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await expect(page.locator('vite-error-overlay')).toHaveCount(0);
    expect(errors).toEqual([]);
  } finally { await fixture.stop(false); }
});
