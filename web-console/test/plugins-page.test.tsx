// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import type { PluginInventoryEntry, PluginInventoryPage, PluginRef, SourcePolicyDocument } from '../../protocol/app-server/v102';
import { OutcomeUncertain } from '../src/client/errors';
import { createWorkflowPort } from '../src/app/workflows/port';
import { writeMembership } from '../src/app/membership-write';
import { extensionEntries, standaloneEntries } from '../src/app/resources/shared/inventory';
import { ResourceSurface } from '../src/app/resources/ResourceSurface';
import { WorkspaceAssociations } from '../src/workspaces/associations';
import { WorkspaceAuthority } from '../src/workspaces/authority';
import type { WorkspacePluginOperation, WorkspacePluginResult } from '../shared/workspaces/host';
import { cfg3Client, cfg3Host } from './cfg3-fixture';
import { chooseOption } from './settings-harness';

afterEach(cleanup);

const reference: PluginRef = { source: { scope: 'user', authority: 'user-root', binding: 'cad' }, name: 'cad', release: { kind: 'version', version: '1.2.0' } };
it.each(['skill', 'agent', 'workflow', 'mcp'] as const)('keeps bundled %s definitions available to pickers but out of standalone catalogs', family => {
  const { source, effective } = cfg3Client();
  const location = { scope: 'user' as const, path: 'fixture' };
  source.prospective_resources = { ...effective.resources, definitions: [
    { family, name: 'bundled', location, valid: true, plugin: { binding: 'cad', reference } },
    { family, name: 'independent', location, valid: true },
  ] };
  expect(extensionEntries(source, 'user', family).some(entry => entry.name === 'bundled')).toBe(true);
  for (const scope of ['user', 'workspace'] as const) {
    const names = standaloneEntries(source, scope, family).map(entry => entry.name);
    expect(names).toContain('independent');
    expect(names).not.toContain('bundled');
  }
});

const installed: PluginInventoryEntry = {
  binding: 'cad', metadata: { name: 'CAD helper', version: '1.2.0', description: 'Inspect drawings' }, installation: reference,
  installation_revision: 'install-1', refresh_revision: 'release-1', owner: 'user', relationship: 'owned', desired_enabled: true,
  effective_ref: reference, authored: { enabled: true }, shadowed_scopes: [], skill_count: 1, mcp_count: 1, diagnostics: [],
};
const open = async (globalEnabled = true, preparationDiagnostic?: string, hold?: Promise<void>, second = false,
  delays?: { reply?: Promise<void>; refresh?: Promise<void> }, initial = installed, exposure: SourcePolicyDocument['exposure'] = 'direct', selected = true) => {
  let entry: PluginInventoryEntry | undefined = globalEnabled ? initial : {
    ...installed, authored: undefined, effective_ref: undefined, owner: undefined,
    relationship: 'unbound', desired_enabled: false,
  };
  let other = { ...installed, binding: 'drawing', metadata: { name: 'Drawing' } };
  let revision = 1;
  let selection: SourcePolicyDocument | null = { exposure, selection: ['measure'] };
  let skillSelected = selected;
  let authored: PluginInventoryEntry['authored'];
  const subject = cfg3Client(async op => {
    if (op.method === 'plugin/list' && revision > 1) await delays?.refresh;
    if (op.method === 'plugin/list') return { type: 'plugins', page: page('user', op.params.section) };
    if (op.method === 'plugin/refresh') return { type: 'plugin_refreshed', result: { revision: 'release-2', changed: op.params.force ?? false } };
    if (op.method !== 'configuration/sourceWrite') return;
    const { mutation } = op.params;
    if (mutation.kind === 'config' && mutation.mutation.unit === 'plugin_package' && entry) {
      const change = { root: mutation.mutation.authored?.root, desired_enabled: mutation.mutation.authored?.root?.enabled ?? mutation.mutation.authored?.enabled ?? false, authored: mutation.mutation.authored };
      if (mutation.mutation.binding === 'drawing') other = { ...other, ...change };
      else {
        await hold;
        entry = { ...entry, ...change };
      }
    }
    ++revision;
    if (revision === 2) await delays?.reply;
    if (mutation.kind === 'plugin_directory') entry = mutation.operation.kind === 'remove' ? undefined : installed;
    if (mutation.kind === 'config' && mutation.mutation.unit === 'plugin_skill_selected') skillSelected = mutation.mutation.selected;
    if (mutation.kind === 'config' && mutation.mutation.unit === 'source_tools') selection = mutation.mutation.authored ?? null;
    const diagnostics = mutation.kind === 'plugin_directory' && mutation.operation.kind === 'import' ? [
      { boundary: { kind: 'package_path' as const }, code: 'invalid' as const, severity: 'warning' as const, relative_location: 'assets/broken', message: 'Skipped a broken link' },
    ] : undefined;
    return { type: 'sources_written', revision: `doc-${revision}`, configuration_revision: String(revision), diagnostics };
  });
  function page(scope: 'user' | 'workspace', section?: string | null): PluginInventoryPage {
    const provenance = { binding: 'cad', reference };
    const paused = authored?.disabled_resources?.includes('package');
    const effective = paused ? undefined : authored?.enabled ? authored.reference ? reference : undefined : authored?.enabled === false ? undefined : entry?.effective_ref;
    const row = scope === 'workspace' && entry ? { ...entry, installation: undefined, installation_revision: undefined, authored,
      effective_ref: effective, root: authored?.root ?? entry.root, desired_enabled: !paused && (authored?.root?.enabled ?? authored?.enabled ?? entry.desired_enabled), owner: authored?.enabled != null ? 'workspace' as const : entry.owner,
      relationship: paused ? 'disabled' as const : authored?.enabled != null ? !authored.enabled ? 'disabled' as const : !effective ? 'unavailable' as const
        : globalEnabled ? 'override' as const : 'owned' as const : globalEnabled ? 'inherited' as const : 'unbound' as const } : entry;
    const data: PluginInventoryPage['data'] = section === 'references' && entry ? [{ kind: 'reference', item: reference }]
      : section === 'skills' ? [{ kind: 'component', item: {
      kind: 'skill', description: 'Check drawings', name: 'cad:check', raw_name: 'check', selected: skillSelected, provenance,
    }}] : section === 'resources' ? ([ 'agent', 'workflow', 'hook' ] as const).map(resource => ({
      kind: 'component' as const, item: { kind: 'resource' as const, resource, name: resource, description: resource, hook_preview: resource === 'hook' ? {
        id: 'plugin_cad__hook', phase: 'pre_tool_use' as const, deadline_seconds: '2', handler: { type: 'command' as const, argv: ['inspect-drawings'] },
      } : undefined,
        identity: 'plugin_cad__' + resource, provenance },
    })) : section === 'mcp' ? [{ kind: 'component', item: {
      kind: 'mcp', id: 'plugin:cad:tools', raw_server: 'tools', transport: 'stdio', runs_on: 'execution_client',
      selection, selection_mode: selection?.exposure === 'disabled' ? 'disabled' : selection ? 'exact' : 'absent', preparation: preparationDiagnostic ? 'unavailable' : 'unprepared',
      preparation_diagnostic: preparationDiagnostic, tool_count: 0, provenance,
    }}] : !section && row ? [{ kind: 'entry', item: row }] : [];
    if (second && !section && scope === 'user') data.push({ kind: 'entry', item: other });
    return { target: scope === 'user' ? { kind: 'user' } : { kind: 'workspace', directory: '/workspace/B' }, authority: 'server',
      revision: `cut-${revision}`, document_revision: `doc-${revision}`, directory_revision: `directory-${revision}`,
      skill_selection_mode: 'exact', diagnostics: [], data };
  }
  const workspace = vi.fn(async (_id: string, _endpoint: string, op: WorkspacePluginOperation): Promise<WorkspacePluginResult> => {
    if (op.kind === 'plugin_list') return { kind: 'plugin_list', page: page('workspace', op.query.section) };
    if (op.kind === 'plugin_write' && op.mutation.kind === 'config' && op.mutation.mutation.unit === 'plugin_package') {
      authored = op.mutation.mutation.authored;
      return { kind: 'plugin_write', revision: `doc-${++revision}` };
    }
    throw Error(`Unexpected workspace action ${op.kind}`);
  });
  act(() => subject.publish({ authorityId: 'fixture-native' }));
  const host = { ...cfg3Host(subject), configureWorkspacePlugins: workspace };
  const authority = new WorkspaceAuthority(host);
  render(<ResourceSurface visible module="plugins" client={subject.client} host={host} authority={authority}
    associations={new WorkspaceAssociations(subject.client, authority)} />);
  await screen.findByRole('listitem', { name: initial.metadata?.name ?? initial.binding });
  return { ...subject, workspace };
};

const button = (name: string) => screen.getByRole(/^(Enable|Disable) /.test(name) ? 'switch' : 'button', { name });
const detail = async () => {
  fireEvent.click(button('CAD helper'));
  await screen.findByRole('switch', { name: 'cad:check' });
};
const action = async (name: string) => {
  await waitFor(() => expect((button('More actions') as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(button('More actions'));
  fireEvent.click(await screen.findByRole('menuitem', { name }));
};

it('holds a Global Workflow switch behind a plugin edit and reuses its acknowledged document revision', async () => {
  let release!: () => void;
  const { client, request } = await open(true, undefined, new Promise<void>(resolve => { release = resolve; }));
  await detail();
  const scope = { kind: 'user' } as const;
  const port = createWorkflowPort({ client, scope, host: () => undefined, hostAuthority: undefined });
  fireEvent.click(button('Disable globally'));
  const switching = port.enable('review', 'doc-1', true, scope);
  const writes = () => request.mock.calls.flatMap(([op]) => op.method === 'configuration/sourceWrite' ? [op.params] : []);
  expect(writes()).toHaveLength(1);
  await act(async () => { release(); await switching; });
  expect(writes()).toMatchObject([
    { expected_revision: 'doc-1', mutation: { mutation: { unit: 'plugin_package' } } },
    { expected_revision: 'doc-2', mutation: { mutation: { unit: 'workflow_enabled' } } },
  ]);
  expect(request.mock.calls.some(([op]) => op.method === 'workflow/list')).toBe(false);
});

it.each([true, false])('reads the Workspace plugin stamp after an overlapping Workflow write (accepted %s)', async accepted => {
  const { client, workspace } = await open();
  fireEvent.click(screen.getByRole('tab', { name: 'Workspace' }));
  fireEvent.click(button('Choose Workspace'));
  fireEvent.click(await screen.findByRole('menuitem', { name: 'B' }));
  await screen.findByText('Inherited', { exact: true });
  await detail();
  const target = { kind: 'workspace', directory: '/workspace/B' } as const;
  let settle!: () => void;
  const held = writeMembership(client, target, 'workflow', 'raw-1', async () => 'unused',
    () => new Promise<{ revision: string }>((resolve, reject) => {
      settle = () => accepted ? resolve({ revision: 'raw-2' }) : reject(new OutcomeUncertain());
    }));
  fireEvent.click(button('Disable in this workspace'));
  const writes = () => workspace.mock.calls.filter(([, , op]) => op.kind === 'plugin_write');
  expect(writes()).toHaveLength(0);
  const reads = workspace.mock.calls.length;
  await act(async () => { settle(); await held.catch(() => undefined); });
  await waitFor(() => expect(writes()).toHaveLength(1));
  expect(workspace.mock.calls[reads][2]).toMatchObject({ kind: 'plugin_list' });
  expect(writes()[0][2]).toMatchObject({ expected_revision: 'doc-1' });
});

it.each([false, true])('projects the last plugin click while the first receipt is held (third click %s)', async third => {
  let release!: () => void;
  const { request } = await open(true, undefined, new Promise<void>(resolve => { release = resolve; }));
  await detail();
  const writes = () => request.mock.calls.flatMap(([op]) => op.method === 'configuration/sourceWrite' ? [op.params] : []);
  fireEvent.click(button('Disable globally'));
  expect(screen.getByText('Disabled')).toBeTruthy();
  fireEvent.click(button('Enable globally'));
  if (third) fireEvent.click(button('Disable globally'));
  expect(screen.getByText(third ? 'Disabled' : 'Enabled')).toBeTruthy();
  expect(writes()).toHaveLength(1);
  release();
  await waitFor(() => expect((button('More actions') as HTMLButtonElement).disabled).toBe(false));
  expect(writes()).toMatchObject([
    { expected_revision: 'doc-1', mutation: { mutation: { authored: { enabled: true, root: { enabled: false } } } } },
    ...third ? [] : [{ expected_revision: 'doc-2', mutation: { mutation: { authored: { enabled: true } } } }],
  ]);
  expect(screen.getByText(third ? 'Disabled' : 'Enabled')).toBeTruthy();
});

it.each([true, false])('serializes a second plugin on the shared revision after a held write (accepted %s)', async accepted => {
  let settle!: () => void;
  const hold = new Promise<void>((resolve, reject) => { settle = () => accepted ? resolve() : reject(new OutcomeUncertain()); });
  const { request } = await open(true, undefined, hold, true);
  await detail();
  fireEvent.click(button('Disable globally'));
  fireEvent.click(button('Plugins'));
  fireEvent.click(button('Drawing'));
  await screen.findByRole('switch', { name: 'cad:check' });
  fireEvent.click(button('Disable globally'));
  expect(screen.getByText('Disabled')).toBeTruthy();
  const writes = () => request.mock.calls.flatMap(([op]) => op.method === 'configuration/sourceWrite' ? [op.params] : []);
  expect(writes()).toHaveLength(1);
  settle();
  await waitFor(() => expect((button('More actions') as HTMLButtonElement).disabled).toBe(false));
  expect(writes()).toMatchObject([
    { expected_revision: 'doc-1', mutation: { mutation: { binding: 'cad' } } },
    { expected_revision: accepted ? 'doc-2' : 'doc-1', mutation: { mutation: { binding: 'drawing' } } },
  ]);
  expect(screen.getByText('Disabled')).toBeTruthy();
});

it('keeps queued Global edits bound to Global while the same plugin is open in Workspace', async () => {
  let release!: () => void;
  const { request, workspace } = await open(true, undefined, new Promise<void>(resolve => { release = resolve; }));
  await detail();
  fireEvent.click(button('Disable globally'));
  fireEvent.click(button('Enable globally'));
  fireEvent.click(button('Plugins'));
  fireEvent.click(screen.getByRole('tab', { name: 'Workspace' }));
  fireEvent.click(button('Choose Workspace'));
  fireEvent.click(await screen.findByRole('menuitem', { name: 'B' }));
  await screen.findByRole('button', { name: 'CAD helper' });
  await detail();
  await act(async () => { release(); });
  expect(request.mock.calls.flatMap(([op]) => op.method === 'configuration/sourceWrite' ? [op.params.target.kind] : [])).toEqual(['user', 'user']);
  expect(workspace.mock.calls.some(([, , op]) => op.kind === 'plugin_write')).toBe(false);
  expect(button('Disable in this workspace')).toBeTruthy();
});

it('does not dispatch a queued edit under a replacement authority', async () => {
  let release!: () => void;
  const subject = await open(true, undefined, new Promise<void>(resolve => { release = resolve; }));
  await detail();
  fireEvent.click(button('Disable globally'));
  fireEvent.click(button('Enable globally'));
  act(() => subject.publish({ authorityId: 'new-authority', generation: subject.state.generation + 1 }));
  await screen.findByRole('switch', { name: 'cad:check' });
  await act(async () => { release(); });
  expect(subject.request.mock.calls.filter(([op]) => op.method === 'configuration/sourceWrite')).toHaveLength(1);
  expect(button('Disable globally')).toBeTruthy();
});

it.each([new Error('rejected'), new OutcomeUncertain()])('refreshes after $message without repeating the plugin write', async cause => {
  let reject!: (reason: Error) => void;
  const { request } = await open(true, undefined, new Promise<void>((_, fail) => { reject = fail; }));
  await detail();
  fireEvent.click(button('Disable globally'));
  expect(screen.getByText('Disabled')).toBeTruthy();
  reject(cause);
  await screen.findByText(/rejected|Could not confirm the change/);
  await waitFor(() => expect(button('Disable globally').hasAttribute('data-disabled')).toBe(false));
  expect(request.mock.calls.filter(([op]) => op.method === 'configuration/sourceWrite')).toHaveLength(1);
});

it('asks for a Workspace instead of silently choosing the first one', async () => {
  const { workspace } = await open();
  fireEvent.click(screen.getByRole('tab', { name: 'Workspace' }));
  await screen.findByText('Choose a Workspace to view its resources.');
  expect(button('Choose Workspace')).toBeTruthy();
  expect(workspace).not.toHaveBeenCalled();
});

it('routes Workspace edits through the selected Host and restores the inherited installation', async () => {
  const { workspace } = await open();
  fireEvent.keyDown(screen.getByRole('tab', { name: 'Global' }), { key: 'ArrowLeft' });
  expect(document.activeElement).toBe(screen.getByRole('tab', { name: 'Workspace' }));
  fireEvent.click(button('Choose Workspace'));
  fireEvent.click(await screen.findByRole('menuitem', { name: 'B' }));
  expect(document.activeElement).toBe(button('Choose Workspace'));
  await screen.findByText('Inherited', { exact: true });
  await detail();
  fireEvent.click(button('Disable in this workspace'));
  await screen.findByText('Explicitly disabled here');
  await action('Restore global settings');
  await screen.findByText('Inherited', { exact: true });
  const writes = workspace.mock.calls.filter(([, , op]) => op.kind === 'plugin_write');
  expect(writes).toMatchObject([
    ['B', 'ws://fixture.invalid/', { scope: { authorityId: 'fixture-host' }, native: 'fixture-native', expected_directory: '/workspace/B',
      expected_revision: 'doc-1', mutation: { mutation: { unit: 'plugin_package', binding: 'cad', authored: { root: { enabled: false, code_mode: false } } } } }],
    ['B', 'ws://fixture.invalid/', { expected_revision: 'doc-2', mutation: { mutation: { unit: 'plugin_package', binding: 'cad', authored: null } } }],
  ]);
  await action('Manage global installation');
  await screen.findByRole('switch', { name: 'Disable globally' });
});

it.each([true, false])('binds the Global installation when enabling in Workspace (previously enabled: %s)', async globalEnabled => {
  const { workspace } = await open(globalEnabled);
  fireEvent.click(screen.getByRole('tab', { name: 'Workspace' }));
  fireEvent.click(button('Choose Workspace'));
  fireEvent.click(await screen.findByRole('menuitem', { name: 'B' }));
  await screen.findByRole('button', { name: 'CAD helper' });
  await detail();
  if (globalEnabled) {
    fireEvent.click(button('Disable in this workspace'));
    await screen.findByText('Explicitly disabled here');
  }
  fireEvent.click(button('Enable in this workspace'));
  const write = () => workspace.mock.calls.filter(([, , op]) => op.kind === 'plugin_write').at(-1)?.[2];
  if (globalEnabled) {
    await waitFor(() => expect(write()).toHaveProperty('mutation.mutation.authored.root.enabled', true));
    await screen.findByText('Inherited', { exact: true });
    return;
  }
  await waitFor(() => expect(write()).toMatchObject({
    mutation: { mutation: { authored: { enabled: true, reference: { scope: 'user', binding: 'cad' } } } },
  }));
  expect(write()).toHaveProperty('mutation.mutation.authored.reference', { scope: 'user', binding: 'cad' });
  await screen.findByRole('switch', { name: 'Disable in this workspace' });
  expect(screen.queryByText('Unavailable', { exact: true })).toBeNull();
});

it('shows the Execution Client startup diagnostic next to the MCP server', async () => {
  const message = 'Install missing-command on the Execution Client.';
  await open(true, message);
  await detail();
  const server = screen.getByRole('listitem', { name: 'tools' });
  expect(within(server).getByText(message)).toBeTruthy();
});

it('submits exact member and permission edits and keeps the three refresh actions separate', async () => {
  const { request } = await open();
  fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'Global installation' } });
  await detail();
  expect(screen.getByText('MCP not prepared')).toBeTruthy();
  expect(screen.queryByText('Applied to this Session')).toBeNull();
  fireEvent.click(screen.getByRole('switch', { name: 'cad:check' }));
  await waitFor(() => expect(screen.getByRole('switch', { name: 'cad:check' }).getAttribute('aria-checked')).toBe('false'));
  fireEvent.click(button('tools'));
  fireEvent.click(button('Tool selection for plugin:cad:tools'));
  fireEvent.change(screen.getByLabelText('Raw tool name'), { target: { value: 'align' } });
  fireEvent.click(button('Select tool'));
  await screen.findByRole('checkbox', { name: 'align' });
  const server = screen.getByRole('listitem', { name: 'tools' });
  const rules = within(server).getAllByText('Permissions', { selector: 'summary' })[0].parentElement!;
  fireEvent.click(within(rules).getByText('Permissions'));
  await chooseOption('Plan', 'Deny', within(rules));
  fireEvent.click(within(rules).getByRole('button', { name: 'Save approval rules' }));
  await waitFor(() => expect(request.mock.calls.map(([op]) => op).filter(op => op.method === 'configuration/sourceWrite').map(op => op.params)).toMatchObject([
    { expected_revision: 'doc-1', mutation: { mutation: { unit: 'plugin_skill_selected', name: 'cad:check', selected: false } } },
    { expected_revision: 'doc-2', mutation: { mutation: { unit: 'source_tools', id: 'plugin:cad:tools', authored: { exposure: 'direct', selection: ['measure', 'align'] } } } },
    { expected_revision: 'doc-3', mutation: { mutation: { unit: 'plugin_mcp_policy', binding: 'cad', raw_server: 'tools', permissions: { plan: 'deny' } } } },
  ]));
  await waitFor(() => expect((button('More actions') as HTMLButtonElement).disabled).toBe(false));
  await action('Check version');
  await screen.findByText('The declared version is unchanged.');
  await action('Force reload');
  await screen.findByText('Plugin refreshed.');
  expect(request.mock.calls.flatMap(([op]) => op.method === 'plugin/refresh' ? [op.params] : [])).toMatchObject([
    { target: { kind: 'user' }, expected_revision: 'release-1', force: false }, { force: true },
  ]);
  fireEvent.click(button('Plugins'));
  const reads = request.mock.calls.filter(([op]) => op.method === 'plugin/list').length;
  fireEvent.click(button('Reload plugin list'));
  await waitFor(() => expect(request.mock.calls.filter(([op]) => op.method === 'plugin/list').length).toBeGreaterThan(reads));
});

it('clicking the visible skill name toggles the same selection as the switch', async () => {
  const { request } = await open();
  await detail();
  fireEvent.click(screen.getByText('check'));
  await waitFor(() => expect(screen.getByRole('switch', { name: 'cad:check' }).getAttribute('aria-checked')).toBe('false'));
  await waitFor(() => expect(request.mock.calls.map(([op]) => op).filter(op => op.method === 'configuration/sourceWrite').map(op => op.params)).toMatchObject([
    { mutation: { mutation: { unit: 'plugin_skill_selected', name: 'cad:check', selected: false } } },
  ]));
});

it('disables a plugin source when its last exact tool is cleared through the visible label', async () => {
  const { request } = await open();
  await detail();
  fireEvent.click(button('tools'));
  fireEvent.click(button('Tool selection for plugin:cad:tools'));
  const tool = await screen.findByRole('checkbox', { name: 'measure' });
  await waitFor(() => expect(tool.getAttribute('aria-checked')).toBe('true'));
  fireEvent.click(within(tool.closest('label')!).getByText('measure'));
  await waitFor(() => expect(request.mock.calls.flatMap(([op]) => op.method === 'configuration/sourceWrite' ? [op.params.mutation] : [])).toEqual([
    { kind: 'config', mutation: { unit: 'source_tools', id: 'plugin:cad:tools', authored: { exposure: 'disabled', selection: ['measure'] } } },
  ]));
});

it('confirms server directory changes and restores focus after removal', async () => {
  const { request } = await open();
  await detail();
  await action('Remove installation');
  const confirm = screen.getByRole('dialog', { name: 'Remove installation' });
  await waitFor(() => expect(document.activeElement).toBe(within(confirm).getByRole('button', { name: 'Cancel' })));
  fireEvent.click(within(confirm).getByRole('button', { name: 'Remove installation' }));
  await screen.findByText('Installation removed.');
  expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Plugins' }));
  await waitFor(() => expect((button('Import plugin directory') as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(button('Import plugin directory'));
  const form = within(screen.getByRole('dialog', { name: 'Import plugin directory' }));
  expect(form.getByText('Install in Global.')).toBeTruthy();
  expect((form.getByLabelText('Source machine') as HTMLSelectElement).value).toBe('server');
  fireEvent.change(form.getByLabelText('Server directory path'), { target: { value: '/home/user/cad' } });
  fireEvent.change(form.getByLabelText('Installation name'), { target: { value: 'cad' } });
  fireEvent.click(form.getByRole('button', { name: 'Import plugin directory' }));
  await screen.findByRole('listitem', { name: 'CAD helper' });
  expect(await screen.findByText('assets/broken')).toBeTruthy();
  expect(request.mock.calls.flatMap(([op]) => op.method === 'configuration/sourceWrite' ? [op.params] : [])).toMatchObject([
    { target: { kind: 'user' }, expected_revision: 'directory-1', mutation: { kind: 'plugin_directory', operation: { kind: 'remove', binding: 'cad', expected_installation: 'install-1' } } },
    { target: { kind: 'user' }, expected_revision: 'directory-2', mutation: { kind: 'plugin_directory', operation: { kind: 'import', binding: 'cad', source: { kind: 'server', directory: '/home/user/cad' } } } },
  ]);
});

it.each([false, true])('reconciles a committed disable before sending the queued enable after reconnect (interrupted read %s)', async interrupted => {
  let reject!: (reason: Error) => void;
  const reply = new Promise<void>((_, fail) => { reject = fail; });
  const subject = await open(true, undefined, undefined, false, { reply });
  await detail();
  await act(async () => { fireEvent.click(button('Disable globally')); });
  fireEvent.click(button('Enable globally'));
  await act(async () => {
    subject.publish({ connection: 'disconnected' });
    reject(new OutcomeUncertain());
  });
  if (interrupted) {
    await act(async () => {
      subject.publish({ connection: 'connected', generation: subject.state.generation + 1 });
      await Promise.resolve();
      subject.publish({ connection: 'disconnected' });
    });
  }
  act(() => subject.publish({ connection: 'connected', generation: subject.state.generation + 1 }));
  await waitFor(() => expect((button('More actions') as HTMLButtonElement).disabled).toBe(false));
  expect(subject.request.mock.calls.flatMap(([op]) => op.method === 'configuration/sourceWrite' ? [op.params] : [])).toMatchObject([
    { expected_revision: 'doc-1', mutation: { mutation: { authored: { enabled: true, root: { enabled: false } } } } },
    { expected_revision: 'doc-2', mutation: { mutation: { authored: { enabled: true } } } },
  ]);
});

it('accepts another toggle on the acknowledged revision during a slow catalog refresh', async () => {
  let release!: () => void;
  const refresh = new Promise<void>(resolve => { release = resolve; });
  const { request } = await open(true, undefined, undefined, false, { refresh });
  await detail();
  await act(async () => { fireEvent.click(button('Disable globally')); });
  expect(button('Enable globally').hasAttribute('data-disabled')).toBe(false);
  fireEvent.click(button('Enable globally'));
  expect(request.mock.calls.flatMap(([op]) => op.method === 'configuration/sourceWrite' ? [op.params] : [])).toMatchObject([
    { expected_revision: 'doc-1', mutation: { mutation: { authored: { enabled: true, root: { enabled: false } } } } },
    { expected_revision: 'doc-2', mutation: { mutation: { authored: { enabled: true } } } },
  ]);
  await act(async () => { release(); });
  expect(button('Disable globally')).toBeTruthy();
});

it('distinguishes invalid plugin manifests from component errors in the catalog', async () => {
  await open(true, undefined, undefined, false, undefined, {
    ...installed, relationship: 'invalid', skill_count: 0, mcp_count: 0,
    diagnostics: [{ boundary: { kind: 'manifest' }, code: 'invalid', severity: 'error', relative_location: 'plugin.json', message: 'Invalid manifest' }],
  });
  const row = within(screen.getByRole('listitem', { name: 'CAD helper' }));
  expect(row.getByText('Invalid')).toBeTruthy();
  expect(row.queryByText('Component errors')).toBeNull();
});

it('keeps per-resource overrides across package switches on the list', async () => {
  const { request } = await open();
  await detail();
  for (const name of ['agent', 'workflow', 'hook']) {
    const toggle = screen.getByRole('switch', { name });
    await waitFor(() => expect(toggle.hasAttribute('data-disabled')).toBe(false));
    fireEvent.click(toggle);
    await waitFor(() => expect(toggle.getAttribute('aria-checked')).toBe('false'));
  }
  fireEvent.click(button('Plugins'));
  await waitFor(() => expect(button('Disable globally · CAD helper').hasAttribute('data-disabled')).toBe(false));
  fireEvent.click(button('Disable globally · CAD helper'));
  await waitFor(() => expect(request.mock.calls.flatMap(([op]) => op.method === 'configuration/sourceWrite' ? [op.params] : []).at(-1))
    .toMatchObject({ mutation: { mutation: { authored: { enabled: true, root: { enabled: false }, disabled_resources: ['agent:agent','hook:hook','workflow:workflow'] } } } }));
});

it('restores Code Mode and exact tool selection when toggling an MCP server', async () => {
  const { request } = await open(true, undefined, undefined, false, undefined, installed, 'code_mode');
  await detail();
  const toggle = () => screen.getByRole('switch', { name: 'tools' });
  for (const checked of ['false', 'true']) {
    if (checked === 'true') {
      fireEvent.click(button('Plugins'));
      await detail();
      expect(toggle().getAttribute('aria-checked')).toBe('false');
    }
    fireEvent.click(toggle());
    await waitFor(() => expect(toggle().getAttribute('aria-checked')).toBe(checked));
  }
  const writes = request.mock.calls.flatMap(([op]) => op.method === 'configuration/sourceWrite' ? [op.params.mutation] : []);
  expect(writes).toMatchObject([['mcp:tools'], []].map(disabled_resources => ({
    mutation: { unit: 'plugin_package', authored: { disabled_resources } },
  })));
});

it('enables a skill excluded by both package and exact selection in one click', async () => {
  const { request } = await open(true, undefined, undefined, false, undefined, {
    ...installed, authored: { enabled: true, disabled_resources: ['skill:check'] },
  }, 'direct', false);
  await detail();
  const toggle = () => screen.getByRole('switch', { name: 'cad:check' });
  fireEvent.click(toggle());
  await waitFor(() => expect(toggle().getAttribute('aria-checked')).toBe('true'));
  const writes = request.mock.calls.flatMap(([op]) => op.method === 'configuration/sourceWrite' ? [op.params] : []);
  expect(writes).toMatchObject([
    { expected_revision: 'doc-1', mutation: { mutation: { authored: { disabled_resources: [] } } } },
    { expected_revision: 'doc-2', mutation: { mutation: { unit: 'plugin_skill_selected', selected: true } } },
  ]);
});

it('shows the Global hook handler before activation without authorizing or running it', async () => {
  const { request } = await open(false);
  await detail();
  fireEvent.click(button('hook'));
  expect(await screen.findByText(/inspect-drawings/)).toBeTruthy();
  expect(request.mock.calls.every(([op]) => op.method === 'plugin/list')).toBe(true);
});

it('toggles one inherited MCP without taking ownership of the installation', async () => {
  const { workspace } = await open();
  fireEvent.click(screen.getByRole('tab', { name: 'Workspace' }));
  fireEvent.click(button('Choose Workspace'));
  fireEvent.click(await screen.findByRole('menuitem', { name: 'B' }));
  await screen.findByRole('button', { name: 'CAD helper' });
  await detail();
  const toggle = () => screen.getByRole('switch', { name: 'tools' });
  for (const checked of ['false', 'true']) {
    fireEvent.click(toggle());
    await waitFor(() => expect(toggle().getAttribute('aria-checked')).toBe(checked));
  }
  expect(workspace.mock.calls.flatMap(([, , op]) => op.kind === 'plugin_write' ? [op.mutation] : []))
    .toEqual([{ disabled_resources: ['mcp:tools'] }, null].map(authored => ({
      kind: 'config', mutation: { unit: 'plugin_package', binding: 'cad', authored },
    })));
});

it('keeps only local exclusions when pausing and resuming an inherited package', async () => {
  const { workspace } = await open(true, undefined, undefined, false, undefined, {
    ...installed, disabled_resources: ['skill:check'],
  });
  fireEvent.click(screen.getByRole('tab', { name: 'Workspace' }));
  fireEvent.click(button('Choose Workspace'));
  fireEvent.click(await screen.findByRole('menuitem', { name: 'B' }));
  await screen.findByRole('button', { name: 'CAD helper' });
  await detail();
  const server = () => screen.getByRole('switch', { name: 'tools' });
  fireEvent.click(server());
  await waitFor(() => expect(server().getAttribute('aria-checked')).toBe('false'));
  fireEvent.click(button('Disable in this workspace'));
  await screen.findByText('Explicitly disabled here');
  fireEvent.click(button('Enable in this workspace'));
  await screen.findByText('Inherited', { exact: true });
  expect(server().getAttribute('aria-checked')).toBe('false');
  expect(screen.getByRole('switch', { name: 'cad:check' }).getAttribute('aria-checked')).toBe('false');
  expect(workspace.mock.calls.flatMap(([, , op]) => op.kind === 'plugin_write' ? [op.mutation] : []))
    .toEqual([undefined, false, true].map(enabled => ({
      kind: 'config', mutation: { unit: 'plugin_package', binding: 'cad', authored: {
        disabled_resources: ['mcp:tools'], ...(enabled !== undefined && { root: { enabled, code_mode: false } }),
      } },
    })));
});
