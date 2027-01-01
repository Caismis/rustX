import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { cfg3Client, cfg3Host } from './cfg3-fixture';
import { openResourceModule, settingsReady, SettingsSurface } from './settings-harness';
import { userSettingsTarget, workspaceSettingsTarget } from '../src/app/settings/projection';
import type { MethodResult, SkillDisplay } from '../../protocol/app-server/v109';

afterEach(cleanup);
const writes = (subject: ReturnType<typeof cfg3Client>) => subject.request.mock.calls.flatMap(([op]) => op.method === 'configuration/sourceWrite' ? [op.params] : []);

type SkillsPage = Extract<MethodResult, { type: 'skills' }>;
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
function catalogPage(names: string[], next_offset: number | null = null): SkillsPage {
  return { type: 'skills', authority: 'authoring', page: { revision: 'catalog-1', next_offset, diagnostics: [], diagnostics_truncated: false,
    data: names.map(name => ({ catalog: { name, description: `Skill ${name}`, location: `/skills/${name}/SKILL.md` },
      provenance: { name, source: 'user', location: `/skills/${name}/SKILL.md`, shadowed: [] },
      metadata_revision: 'skill-1', pause_revision: 'pause-1', disable_model_invocation: false, enabled_by_default: true })) } };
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
  subject.source.prospective_resources = { ...subject.effective.resources, agents: { reviewer: {
    identity: { kind: 'named', name: 'reviewer' }, tools: [], agent_controls: [], skills: [original.provenance], agents: [],
    workflows: [], plugins: [], diagnostics: [], tool_selection: { native: {}, sources: {} },
    terminal: 'background', routes: { native: {}, registered: {}, sources: {} },
  } } };
  render(<SettingsSurface client={subject.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(subject)} />);
  await settingsReady();
  await openResourceModule('skills');
  const row = within(await screen.findByRole('listitem', { name: 'proof' }));
  const refresh = screen.getByRole('button', { name: 'Refresh' });
  fireEvent.click(row.getByRole('button', { name: 'proof' }));
  const preview = within(await screen.findByRole('dialog', { name: 'proof' }));
  if (scenario === 'replacement') {
    await preview.findByText('package-1');
    expect(preview.getByText('Referenced by subagents: reviewer')).toBeTruthy();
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


it('pauses an inherited skill against the workspace decision revision only', async () => {
  let paused = false;
  const subject = cfg3Client(async op => {
    if (op.method === 'skills/list') {
      const result = catalogPage(['review']);
      Object.assign(result.page.data[0], { paused, pause_revision: paused ? 'pause-2' : 'pause-1' });
      return result;
    }
    if (op.method === 'configuration/sourceWrite' && op.params.mutation.kind === 'skill_paused') {
      paused = op.params.mutation.paused;
      return { type: 'sources_written', revision: 'pause-2', configuration_revision: null };
    }
  });
  render(<SettingsSurface client={subject.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(subject)} />);
  await settingsReady();
  await openResourceModule('skills');
  const row = within(await screen.findByRole('listitem', { name: 'review' }));
  fireEvent.click(row.getByRole('switch'));
  await waitFor(() => expect(writes(subject)).toHaveLength(1));
  expect(writes(subject)[0]).toMatchObject({
    target: { kind: 'workspace' }, expected_revision: 'pause-1',
    mutation: { kind: 'skill_paused', name: 'review', paused: true },
  });
  await waitFor(() => expect(row.getByRole('switch').getAttribute('aria-checked')).toBe('false'));
});

it('offers restoration on the workspace override and confirms both paths without writing on cancel', async () => {
  const subject = cfg3Client(async op => {
    if (op.method !== 'skills/list') return;
    const page = catalogPage(['review']);
    const skill = page.page.data[0];
    skill.operation_revision = 'override';
    skill.provenance.source = 'workspace';
    skill.provenance.shadowed = [{ source: 'user', location: '/personal/review/SKILL.md' }];
    return page;
  });
  render(<SettingsSurface client={subject.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(subject)} />);
  await settingsReady();
  await openResourceModule('skills');
  fireEvent.click(await screen.findByRole('button', { name: 'Actions for review' }));
  fireEvent.click(await screen.findByRole('menuitem', { name: 'Restore inheritance' }));
  const dialog = within(await screen.findByRole('dialog', { name: 'Restore the inherited skill?' }));
  expect(dialog.getByText('/skills/review')).toBeTruthy();
  expect(dialog.getByText(/personal\/review\/SKILL.md/)).toBeTruthy();
  fireEvent.click(dialog.getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(writes(subject)).toEqual([]);
});

it.each(['removed', 'replaced'])('keeps the workspace skill editor on its original source when %s', async scenario => {
  let removed = false;
  const local = catalogPage(['proof']);
  const mine = local.page.data[0];
  mine.provenance.source = 'workspace';
  mine.display = { revision: 'display1', authored: { short_description: 'Original' } };
  mine.operation_revision = 'op1';
  const personal = catalogPage(['proof']);
  const other = personal.page.data[0];
  other.catalog.location = other.provenance.location = '/personal/proof/SKILL.md';
  other.operation_revision = 'op2';
  const subject = cfg3Client(async op => {
    if (op.method === 'skills/list') return removed || op.params.target.kind === 'user' ? personal : local;
    if (op.method === 'skills/read') {
      const replaced = removed || scenario === 'replaced';
      return { type: 'skill_content', content: { skill: replaced ? other : mine, kind: 'instructions', revision: 'body',
        data_base64: btoa(replaced ? 'Personal body' : 'Local body'), next_offset: null } };
    }
    if (op.method === 'configuration/sourceWrite') { removed = true; throw new Error('Workspace package removed'); }
  });
  render(<SettingsSurface client={subject.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(subject)} />);
  await settingsReady();
  await openResourceModule('skills');
  fireEvent.click(await screen.findByRole('button', { name: 'Actions for proof' }));
  fireEvent.click(await screen.findByRole('menuitem', { name: 'Edit display information' }));
  const description = () => screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Short description' });
  if (scenario === 'removed') {
    await screen.findByText('Local body');
    fireEvent.change(description(), { target: { value: 'Unsaved' } });
    const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save' });
    await waitFor(() => expect(save.disabled).toBe(false));
    fireEvent.click(save);
    await screen.findByText('Error: Workspace package removed');
    await waitFor(() => expect(screen.queryByText('Local body')).toBeNull());
    expect(description().value).toBe('Unsaved');
    expect(writes(subject)).toHaveLength(1);
  } else {
    await screen.findByRole('alert');
  }
  expect(screen.queryByText('Personal body')).toBeNull();
});

it.each([true, false])('restores a malformed workspace skill only with the matching native revision (%s)', async matches => {
  const path = '/workspace/A/.agents/skills/review/SKILL.md';
  const shadowed = '/user/.agents/skills/review/SKILL.md';
  const subject = cfg3Client(async op => {
    if (op.method === 'skills/list') {
      const result = catalogPage([]);
      result.page.diagnostics = [{
        kind: 'package_invalid', source: 'workspace', package: matches ? path : '/elsewhere/review/SKILL.md',
        revision: 'restore:revision', cause: { cause: 'malformed_frontmatter', directory: 'review' },
      }];
      return result;
    }
    if (op.method === 'configuration/sourceWrite') return { type: 'sources_written', revision: 'missing', configuration_revision: null };
  });
  subject.source.prospective_resources = { ...subject.effective.resources, definitions: [
    { family: 'skill', name: 'review', location: { scope: 'workspace', path, shadowed }, valid: false },
  ] };
  render(<SettingsSurface client={subject.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(subject)} />);
  await settingsReady();
  await openResourceModule('skills');
  const row = within(await screen.findByRole('listitem', { name: 'review' }));
  expect(row.queryByRole('switch')).toBeNull();
  expect(row.queryByRole('button', { name: 'review' })).toBeNull();
  fireEvent.click(await row.findByRole('button', { name: 'Actions for review' }));
  const restore = await screen.findByRole('menuitem', { name: 'Restore inheritance' });
  if (matches) {
    fireEvent.click(restore);
    const dialog = within(await screen.findByRole('dialog', { name: 'Restore the inherited skill?' }));
    expect(dialog.getByText('/workspace/A/.agents/skills/review')).toBeTruthy();
    expect(dialog.getByText(/user\/.agents\/skills\/review/)).toBeTruthy();
    expect(writes(subject)).toEqual([]);
    fireEvent.click(dialog.getByRole('button', { name: 'Restore inheritance' }));
    await waitFor(() => expect(writes(subject)).toHaveLength(1));
    expect(writes(subject)[0]).toMatchObject({
      target: { kind: 'workspace', directory: '/workspace/A' }, expected_revision: 'restore:revision',
      mutation: { kind: 'skill_delete', name: 'review' },
    });
  } else {
    expect(restore.getAttribute('aria-disabled')).toBe('true');
    expect(writes(subject)).toEqual([]);
  }
  expect(subject.request.mock.calls.some(([request]) => request.method === 'skills/read')).toBe(false);
});
