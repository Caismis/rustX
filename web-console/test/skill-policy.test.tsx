import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { cfg3Client, cfg3Host } from './cfg3-fixture';
import { chooseOption, openResourceModule, settingsReady, SettingsSurface } from './settings-harness';
import { userSettingsTarget, workspaceSettingsTarget } from '../src/app/settings/projection';
import type { MethodResult, SkillDisplay } from '../../protocol/app-server/v103';
import { RpcFailure } from '../src/client/errors';

afterEach(cleanup);
const writes = (subject: ReturnType<typeof cfg3Client>) => subject.request.mock.calls.flatMap(([op]) => op.method === 'configuration/sourceWrite' ? [op.params] : []);

type SkillsPage = Extract<MethodResult, { type: 'skills' }>;
async function skills(workspace = false, options: {
  catalog?: (offset: number, scope: 'workspace' | 'user') => Promise<SkillsPage>;
  selection?: 'all' | string[]; workspaceSelection?: 'all' | string[]; lifecycle?: 'ready' | 'failed';
} = {}) {
  let version = 1;
  const subject = cfg3Client(async (op, source) => {
    if (op.method === 'skills/list' && options.catalog) return options.catalog(op.params.offset ?? 0, op.params.target.kind);
    if (op.method === 'configuration/sourcesRead') {
      const authored = op.params.target.kind === 'workspace' ? source.workspace?.authored?.agent?.skills : undefined;
      source.resolved = { agent: { skills: authored ?? source.user.authored?.agent?.skills ?? 'all' } };
    }
    if (op.method !== 'configuration/sourceWrite' || op.params.mutation.kind !== 'config' || op.params.mutation.mutation.unit !== 'skills') return;
    const document = source[op.params.target.kind]!;
    document.authored!.agent ??= {};
    const value = op.params.mutation.mutation.authored;
    if (value === null) delete document.authored!.agent.skills;
    else document.authored!.agent.skills = value;
    document.revision = `${op.params.target.kind}-${++version}`;
    return { type: 'sources_written', revision: document.revision, configuration_revision: null };
  });
  subject.source.user.authored!.agent = { skills: options.selection ?? 'all' };
  if (options.workspaceSelection !== undefined) subject.source.workspace!.authored!.agent = { skills: options.workspaceSelection };
  subject.source.prospective_resources = { ...subject.effective.resources, definitions: ['a', 'b'].map(name => ({
    family: 'skill', name, valid: true, location: { scope: 'user', path: `/skills/${name}/SKILL.md` },
  })) };
  render(<SettingsSurface client={subject.client} target={workspace ? workspaceSettingsTarget('A', 'A') : userSettingsTarget} host={cfg3Host(subject)} />);
  await settingsReady();
  await openResourceModule('skills', options.lifecycle);
  await screen.findByRole('listitem', { name: 'a' });
  return subject;
}
const toggle = (name: string) => within(screen.getByRole('listitem', { name })).getByRole('switch');

it.each(['own catalog', 'early Save', 'external catalog'] as const)(
  'preserves a second display edit and its revision across %s', async timing => {
    const workspace = timing === 'early Save';
    const page = catalogPage(['proof']).page;
    const skill = page.data[0];
    if (workspace) skill.provenance.source = 'workspace';
    let display: SkillDisplay = { revision: 'display-1', authored: { short_description: 'Original' } };
    const iconPath = './assets/icon-generated.svg';
    let release!: () => void;
    const refresh = new Promise<void>(resolve => { release = resolve; });
    let heldLists = 0;
    const subject = cfg3Client(async op => {
      if (op.method === 'skills/list') {
        if (workspace && op.params.target.kind === 'user') return catalogPage([]);
        if (display.revision !== 'display-1') { heldLists++; await refresh; }
        return { type: 'skills', authority: 'authoring', page: { ...page, data: [{ ...skill, display: structuredClone(display) }] } };
      }
      if (op.method === 'skills/read' && op.params.kind === 'metadata') {
        return { type: 'skill_content', content: { skill: { ...skill, display }, revision: skill.metadata_revision,
          kind: 'metadata', data_base64: 'ew==', next_offset: '1' } };
      }
      if (op.method === 'configuration/sourceWrite' && op.params.mutation.kind === 'skill_display') {
        if (op.params.expected_revision !== display.revision) throw new Error('Display revision conflict');
        const { authored, upload } = op.params.mutation;
        const revision = display.revision === 'display-1' ? 'display-2' : 'display-3';
        display = { revision, authored: upload ? { ...authored, icon_small: iconPath } : authored };
        return { type: 'sources_written', revision, configuration_revision: 'config-revision' };
      }
    });
    render(<SettingsSurface client={subject.client} target={workspace ? workspaceSettingsTarget('A', 'A') : userSettingsTarget} host={cfg3Host(subject)} />);
    await settingsReady();
    await openResourceModule('skills');
    fireEvent.click(await screen.findByRole('button', { name: 'Actions for proof' }));
    fireEvent.click(await screen.findByRole('menuitem', { name: 'Edit display information' }));
    const description = () => screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Short description' });
    const save = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Save' });
    fireEvent.change(description(), { target: { value: 'First edit' } });
    if (timing !== 'external catalog') {
      let onDecode!: () => void;
      const decoded = new Promise<void>(resolve => { onDecode = resolve; });
      vi.stubGlobal('Image', class { async decode() { onDecode(); } });
      try {
        const file = new File(['<svg/>'], 'first.svg', { type: 'image/svg+xml' });
        await act(async () => {
          fireEvent.change(screen.getByLabelText('Upload image', { selector: 'input' }), { target: { files: [file] } });
          await decoded;
        });
        expect(screen.getByText(file.name)).toBeTruthy();
      } finally { vi.unstubAllGlobals(); }
    }
    await waitFor(() => expect(save().disabled).toBe(false));
    fireEvent.click(save());
    await waitFor(() => {
      expect(heldLists).toBeGreaterThan(0);
      expect(description().matches(':disabled')).toBe(false);
      expect(save().disabled).toBe(true);
    }, { timeout: 10_000 });
    fireEvent.change(description(), { target: { value: 'Second edit' } });
    fireEvent.click(screen.getByRole('button', { name: 'Skills' }));
    fireEvent.click(await screen.findByRole('button', { name: 'Keep editing' }));
    if (timing === 'external catalog') display = { revision: 'display-1', authored: { short_description: 'Original' } };
    if (timing !== 'early Save') await act(async () => release());
    expect(description().value).toBe('Second edit');
    expect(save().disabled).toBe(false);
    fireEvent.click(save());
    await waitFor(() => expect(writes(subject)).toHaveLength(2));
    expect(writes(subject)[1]).toMatchObject({ expected_revision: 'display-2', mutation: { authored: { short_description: 'Second edit' } } });
    if (timing === 'external catalog') {
      await screen.findByText(/Display revision conflict/);
      expect(description().value).toBe('Second edit');
      fireEvent.click(save());
      await waitFor(() => expect(writes(subject)).toHaveLength(3));
      expect(writes(subject)[2].expected_revision).toBe('display-2');
      fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
      await waitFor(() => expect(description().value).toBe('Original'));
    } else {
      expect(writes(subject)[1].mutation).toMatchObject({ authored: { icon_small: iconPath }, upload: undefined });
      await act(async () => release());
      await waitFor(() => expect(screen.getByLabelText<HTMLInputElement>('Small icon path').value).toBe(iconPath));
    }
    expect(save().disabled).toBe(true);
  },
  20_000,
);
const policy = () => screen.getByRole('combobox', { name: /Skill access$/ });
async function settled() { await waitFor(() => expect((policy() as HTMLButtonElement).disabled).toBe(false)); }

function catalogPage(names: string[], next_offset: number | null = null): SkillsPage {
  return { type: 'skills', authority: 'authoring', page: { revision: 'catalog-1', next_offset, diagnostics: [], diagnostics_truncated: false,
    data: names.map(name => ({ catalog: { name, description: `Skill ${name}`, location: `/skills/${name}/SKILL.md` },
      provenance: { name, source: 'user', location: `/skills/${name}/SKILL.md`, shadowed: [] },
      metadata_revision: 'skill-1', disable_model_invocation: false, enabled_by_default: true })) } };
}

it.each(['fallback', 'replacement', 'second page'] as const)('keeps preview content and actions on one skill revision during %s', async scenario => {
  const original = catalogPage(['proof']).page.data[0];
  original.provenance.source = 'workspace';
  original.operation_revision = 'package-1';
  const changed = { ...original, operation_revision: 'package-2' };
  let listed = original;
  const subject = cfg3Client(async op => {
    if (op.method === 'skills/list') {
      if (op.params.target.kind === 'user') return catalogPage([]);
      const result = catalogPage([]);
      result.page.data = [listed];
      return result;
    }
    if (op.method === 'skills/read') {
      const first = scenario === 'second page' && op.params.offset === '0';
      const skill = scenario === 'fallback' ? { ...original, provenance: { ...original.provenance, source: 'user' as const } }
        : scenario === 'second page' && !first ? changed : listed;
      return { type: 'skill_content', content: { skill, kind: 'instructions', revision: 'bytes',
        data_base64: btoa(skill.operation_revision!), next_offset: first ? '9' : null } };
    }
  });
  render(<SettingsSurface client={subject.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(subject)} />);
  await settingsReady();
  await openResourceModule('skills');
  const row = within(await screen.findByRole('listitem', { name: 'proof' }));
  const refresh = screen.getByRole('button', { name: 'Refresh' });
  fireEvent.click(row.getByRole('button', { name: 'proof' }));
  const preview = within(await screen.findByRole('dialog', { name: 'proof' }));
  if (scenario === 'replacement') {
    await preview.findByText('package-1');
    expect(preview.getByRole('switch')).toBeTruthy();
    listed = changed;
    fireEvent.click(refresh);
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    fireEvent.click(row.getByRole('button', { name: 'proof' }));
    await within(await screen.findByRole('dialog')).findByText('package-2');
  } else {
    await preview.findByRole('alert');
    expect(preview.queryByText(/package-|SKILL.md/)).toBeNull();
    expect(preview.queryByRole('switch')).toBeNull();
    expect(preview.queryByRole('button', { name: /Actions for/ })).toBeNull();
  }
  expect(writes(subject)).toHaveLength(0);
});

it.each(['loading', 'failed', 'page-failed'] as const)('cannot freeze all from a %s catalog, while explicit None stays available', async state => {
  let release!: (value: SkillsPage) => void;
  const held = new Promise<SkillsPage>(resolve => { release = resolve; });
  const subject = await skills(false, { catalog: async offset => {
    if (state === 'loading') return held;
    if (state === 'page-failed' && offset === 0) return catalogPage(['a'], 32);
    throw new Error('Catalog unavailable');
  } });
  if (state !== 'loading') await screen.findByText(/Catalog unavailable/);
  fireEvent.click(policy());
  const selected = await screen.findByRole('option', { name: 'Selected skills' });
  expect(selected.getAttribute('aria-disabled')).toBe('true');
  fireEvent.click(selected);
  expect(writes(subject)).toHaveLength(0);
  expect(subject.source.user.authored!.agent!.skills).toBe('all');
  expect(screen.getByRole('option', { name: 'All skills, including newly discovered' }).getAttribute('aria-disabled')).not.toBe('true');
  const none = screen.getByRole('option', { name: 'None' });
  fireEvent.pointerDown(none);
  fireEvent.click(none);
  await waitFor(() => expect(writes(subject)).toHaveLength(1));
  expect(writes(subject)[0].mutation).toMatchObject({ mutation: { authored: [] } });
  if (state === 'loading') await act(async () => release(catalogPage(['a', 'b'])));
  expect(subject.request.mock.calls.filter(([op]) => op.method === 'skills/list').length).toBeGreaterThanOrEqual(state === 'page-failed' ? 2 : 1);
});

it.each([{ names: ['a', 'b'] }, { names: [] }])('freezes all only from a complete successful catalog $names', async ({ names }) => {
  const subject = await skills(false, { catalog: async () => catalogPage(names) });
  await chooseOption('Skill access', 'Selected skills');
  await waitFor(() => expect(writes(subject)).toHaveLength(1));
  expect(writes(subject)[0].mutation).toMatchObject({ mutation: { authored: names } });
});

it('can author an inherited exact selection when discovery fails', async () => {
  const subject = await skills(true, { selection: ['unlisted'], catalog: async () => { throw new Error('Catalog unavailable'); } });
  await screen.findByText(/Catalog unavailable/);
  await chooseOption('Skill access', 'Selected skills');
  await waitFor(() => expect(writes(subject)).toHaveLength(1));
  expect(writes(subject)[0].mutation).toMatchObject({ mutation: { authored: ['unlisted'] } });
});

it('can restore Workspace inheritance while discovery is unavailable', async () => {
  const subject = await skills(true, { workspaceSelection: 'all', catalog: async () => { throw new Error('Catalog unavailable'); } });
  await screen.findByText(/Catalog unavailable/);
  await chooseOption('Skill access', 'Use global settings');
  await waitFor(() => expect(writes(subject)).toHaveLength(1));
  expect(writes(subject)[0].mutation).toMatchObject({ mutation: { authored: null } });
});

it('withholds Workspace policy edits when the execution authority refuses discovery', async () => {
  const subject = await skills(true, { lifecycle: 'failed', catalog: async (_offset, scope) => {
    if (scope === 'user') return catalogPage(['a', 'b']);
    throw new RpcFailure({ code: -32000, message: 'Client catalog unavailable', data: { kind: 'execution_unavailable' } });
  } });
  await screen.findByText(/Client catalog unavailable/);
  expect(screen.queryByRole('button', { name: /Skill access$/ })).toBeNull();
  expect(writes(subject)).toHaveLength(0);
});

it('restores dynamic all after exact toggles and enables skills discovered afterwards', async () => {
  const subject = await skills();
  fireEvent.click(toggle('a'));
  await waitFor(() => expect(writes(subject)).toHaveLength(1)); await settled();
  expect(writes(subject)[0].mutation).toMatchObject({ mutation: { unit: 'skills', authored: ['b'] } });
  fireEvent.click(toggle('a'));
  await waitFor(() => expect(writes(subject)).toHaveLength(2)); await settled();
  expect(writes(subject)[1].mutation).toMatchObject({ mutation: { authored: ['b', 'a'] } });
  expect(policy().textContent).toContain('Selected skills');
  await chooseOption('Skill access', 'All skills, including newly discovered');
  await waitFor(() => expect(writes(subject)).toHaveLength(3)); await settled();
  expect(writes(subject)[2].mutation).toMatchObject({ mutation: { authored: 'all' } });
  subject.source.prospective_resources!.definitions.push({ family: 'skill', name: 'c', valid: true,
    location: { scope: 'user', path: '/skills/c/SKILL.md' } });
  fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
  await screen.findByRole('listitem', { name: 'c' });
  expect(toggle('c').getAttribute('aria-checked')).toBe('true');
  expect(writes(subject)).toHaveLength(3);
});

it('removes a Workspace override and follows later global selections', async () => {
  const subject = await skills(true);
  expect(policy().textContent).toContain('Use global settings');
  fireEvent.click(toggle('a'));
  await waitFor(() => expect(writes(subject)).toHaveLength(1)); await settled();
  expect(subject.source.workspace!.authored!.agent!.skills).toEqual(['b']);
  await chooseOption('Skill access', 'Use global settings');
  await waitFor(() => expect(writes(subject)).toHaveLength(2)); await settled();
  expect(writes(subject)[1]).toMatchObject({ target: { kind: 'workspace' }, mutation: { mutation: { unit: 'skills', authored: null } } });
  expect(policy().textContent).toContain('Use global settings');
  fireEvent.click(screen.getByRole('tab', { name: 'Global' }));
  await screen.findByRole('listitem', { name: 'a' }); await settled();
  await chooseOption('Skill access', 'None');
  await waitFor(() => expect(writes(subject)).toHaveLength(3)); await settled();
  fireEvent.click(screen.getByRole('tab', { name: 'Workspace' }));
  await screen.findByRole('listitem', { name: 'a' }); await settled();
  expect(policy().textContent).toContain('Use global settings');
  expect(toggle('a').getAttribute('aria-checked')).toBe('false');
  expect(toggle('b').getAttribute('aria-checked')).toBe('false');
  expect(subject.source.workspace!.authored!.agent).not.toHaveProperty('skills');
});

it('keeps explicit none distinct from inherited none and can freeze an exact current selection', async () => {
  const subject = await skills(true);
  await chooseOption('Skill access', 'Selected skills');
  await waitFor(() => expect(writes(subject)).toHaveLength(1)); await settled();
  expect(writes(subject)[0].mutation).toMatchObject({ mutation: { authored: ['a', 'b'] } });
  await chooseOption('Skill access', 'None');
  await waitFor(() => expect(writes(subject)).toHaveLength(2)); await settled();
  expect(writes(subject)[1].mutation).toMatchObject({ mutation: { authored: [] } });
  expect(policy().textContent).toContain('None');
  subject.source.user.authored!.agent!.skills = [];
  await chooseOption('Skill access', 'Use global settings');
  await waitFor(() => expect(writes(subject)).toHaveLength(3)); await settled();
  expect(writes(subject)[2].mutation).toMatchObject({ mutation: { authored: null } });
  expect(policy().textContent).toContain('Use global settings');
  expect(toggle('a').getAttribute('aria-checked')).toBe('false');
  await chooseOption('Skill access', 'None');
  await waitFor(() => expect(writes(subject)).toHaveLength(4)); await settled();
  expect(writes(subject)[3].mutation).toMatchObject({ mutation: { authored: [] } });
  expect(policy().textContent).toContain('None');
});
