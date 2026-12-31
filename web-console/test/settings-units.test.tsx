import { changeJson, readJson, jsonValidity } from './json-editor-helpers';
import { sourceReceipt } from './fixture';
// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { cfg3Client } from './cfg3-fixture';
import { userSettingsTarget } from '../src/app/settings/projection';
import { ModelsPage } from '../src/app/settings/models/ModelsPage';
import { AgentPage } from '../src/app/settings/agent/AgentPage';
import { previewRoute } from '../src/app/settings/tools/ToolFields';
import { ToolsPage } from '../src/app/settings/tools/ToolsPage';
import { EffectiveTools } from '../src/app/settings/tools/EffectiveTools';
import { AgentEditor } from '../src/app/resources/subagents/AgentEditor';
import { cfg3Effective, cfg3Source } from './cfg3-data';
import type { AgentInspection, RuntimeLayer, SourceScope, SourceSettings } from '../../protocol/app-server/v108';
import { chooseOption, confirmAction, renderEditor, sameRevision } from './settings-harness';
import type { WriteOutcome } from '../src/app/settings/machines/port';
import { act } from '@testing-library/react';
afterEach(cleanup);

const noop = () => {};
const modelProbeFixture = { client: cfg3Client().client, target: userSettingsTarget };

function workspaceSource(resolved: Record<string, unknown> = {}) {
  const source = cfg3Source();
  source.target = { kind: 'workspace', directory: '/workspace/A' };
  source.resolved = resolved as never;
  return source;
}
function catalogSource(scope: SourceScope, document: Record<string, unknown>) {
  const source = cfg3Source();
  source.target = scope === 'user' ? { kind: 'user' } : { kind: 'workspace', directory: '/workspace/A' };
  source[scope === 'user' ? 'user' : 'workspace']!.authored = document as never;
  source.resolved = document as never;
  return source;
}
const modelDetail = (source: SourceSettings, scope: SourceScope, revision: string, id: string) =>
  <ModelsPage {...modelProbeFixture} source={source} scope={scope} revision={revision} focus={{ kind: 'model', id }} onFocus={noop} onRefresh={noop} />;
const toolsPage = (source: SourceSettings, _document: RuntimeLayer, _scope: SourceScope, _revision: string) =>
  <ToolsPage source={source} bodyDisabled={false} />;

it('configures a complete reasoning draft, preserves invalid JSON, and clears only the order', async () => {
  const original = cfg3Effective().document.models!.main;
  const { request_params: _, ...rest } = original;
  const main = { ...rest, default_profile: 'z-low', profiles: {
    'z-low': { max_output_tokens: 512, request_params: { effort: 'none' } },
    'a-high': { request_params: { effort: 'high' } },
  } };
  const source = catalogSource('user', { models: { main } });
  const { writes } = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), { source, context: source });
  expect(screen.getByText('Not configured')).toBeTruthy();
  expect(writes).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole('button', { name: 'Configure reasoning order' }));
  const list = () => screen.getByRole('list', { name: 'Reasoning order (low to high)' });
  const ids = () => [...list().children].map(row => row.getAttribute('data-profile-order'));
  expect(ids()).toEqual(['a-high', 'z-low']);
  const json = screen.getByLabelText('API parameters (JSON)');
  changeJson(json, '{"request_params":');
  const up = screen.getByRole('button', { name: 'Move z-low up' });
  fireEvent.click(up);
  expect(ids()).toEqual(['z-low', 'a-high']);
  expect(document.activeElement).toBe(up);
  expect(readJson(json)).toBe('{"request_params":');
  fireEvent.click(screen.getByRole('button', { name: 'Profile a-high' }));
  expect(readJson(screen.getByLabelText('API parameters (JSON)'))).toBe('{"request_params":');
  expect(jsonValidity(json).checkValidity()).toBe(false);
  changeJson(json, JSON.stringify(main.profiles['z-low'].request_params));
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(writes).toHaveBeenCalledTimes(1));
  expect(writes.mock.calls[0][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: {
    ...main, reasoning_profile_order: ['z-low', 'a-high'],
  } } });
  fireEvent.click(screen.getByRole('button', { name: 'Clear reasoning order' }));
  expect(screen.getByText('Not configured')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(writes).toHaveBeenCalledTimes(2));
  expect(writes.mock.calls[1][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: {
    ...main, reasoning_profile_order: undefined,
  } } });
});

it('keeps reasoning membership coherent on add, delete, final delete and reset', async () => {
  const { request_params: _, ...rest } = cfg3Effective().document.models!.main;
  const main = { ...rest, default_profile: 'b', profiles: { a: { request_params: {} }, b: { request_params: {} } }, reasoning_profile_order: ['b', 'a'] };
  const source = catalogSource('user', { models: { main } });
  const { writes } = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), { source, context: source });
  const long = 'custom-profile-with-a-long-identity-'.repeat(5);
  fireEvent.click(screen.getByRole('button', { name: 'Add profile' }));
  fireEvent.change(screen.getByLabelText('New profile identity'), { target: { value: long } });
  fireEvent.keyDown(screen.getByLabelText('New profile identity'), { key: 'Enter' });
  expect(screen.getByRole('status').textContent).toContain(`Profile ${long} was placed last`);
  const ids = () => [...screen.getByRole('list', { name: 'Reasoning order (low to high)' }).children].map(row => row.getAttribute('data-profile-order'));
  expect(ids()).toEqual(['b', 'a', long]);
  fireEvent.click(screen.getByRole('button', { name: 'Delete profile b' }));
  expect(ids()).toEqual(['a', long]);
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(writes).toHaveBeenCalledTimes(1));
  expect(writes.mock.calls[0][0]).toMatchObject({ mutation: { authored: { default_profile: 'a', reasoning_profile_order: ['a', long] } } });
  fireEvent.click(screen.getByRole('button', { name: 'Reset form' }));
  expect(ids()).toEqual(['b', 'a']);
  expect(screen.queryByRole('button', { name: `Profile ${long}` })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Delete profile a' }));
  fireEvent.click(screen.getByRole('button', { name: 'Delete profile b' }));
  expect(screen.queryByRole('list', { name: 'Reasoning order (low to high)' })).toBeNull();
  expect(screen.getByText('Add a profile to configure reasoning levels.')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(writes).toHaveBeenCalledTimes(2));
  expect(writes.mock.calls[1][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: {
    ...rest, profiles: undefined, default_profile: undefined, reasoning_profile_order: undefined,
  } } });
});

it('preserves source-authored protocol overrides when editing unrelated Model fields', async () => {
  const model = { ...cfg3Effective().document.models!.main, capabilities: { ...cfg3Effective().document.models!.main.capabilities }, default_profile: 'deep', reasoning_profile_order: ['quick', 'deep'], profiles: { deep: { max_output_tokens: 2048, request_params: { reasoning: { effort: 'high' }, stop: [null] } }, quick: { request_params: {} } }, compat: { chat_max_tokens_field: 'max_completion_tokens' as const, chat_stream_usage: 'supported' as const, chat_reasoning_replay: 'omit' as const, chat_tool_protocol: 'native' as const } };
  const source = catalogSource('workspace', { models: { main: model } });
  source.user.authored!.models = { main: model };
  const { writes: write, rerender } = await renderEditor(modelDetail(source, 'workspace', 'exact', 'main'), { source, context: source });
  fireEvent.change(screen.getByLabelText('Model ID'), { target: { value: 'new-wire' } });
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(write).toHaveBeenCalledWith({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...model, id: 'new-wire' } } }, 'exact'));
  rerender(<ModelsPage {...modelProbeFixture} source={source} scope="workspace" revision="exact"
    focus={{ kind: 'provider', id: 'transport' }} onFocus={noop} onRefresh={noop} />);
  await confirmAction('Use global default Model main', within(screen.getByRole('listitem', { name: 'main' })));
  await waitFor(() => expect((screen.getAllByRole('button', { name: 'Save' }).pop()! as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(write).toHaveBeenLastCalledWith({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: null } }, 'exact'));
});

it('never authors a protocol from the Model editor', async () => {
  const model = { ...cfg3Effective().document.models!.main, compat: { chat_reasoning_replay: 'reasoning' as const } };
  const source = catalogSource('user', { models: { main: model } });
  const { writes } = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), { source, context: source });
  expect(screen.queryByRole('button', { name: /protocol compatibility/i })).toBeNull();
  for (const label of ['Chat reasoning replay', 'Chat output field', 'Chat stream usage', 'Chat tool protocol', 'Responses storage']) {
    expect(screen.queryByLabelText(label)).toBeNull();
  }
  expect(within(screen.getByRole('dialog', { name: 'Model main' })).queryByLabelText('API format')).toBeNull();
  fireEvent.change(screen.getByLabelText('Model ID'), { target: { value: 'changed-wire' } });
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(writes).toHaveBeenCalledWith({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...model, id: 'changed-wire' } } }, 'r1'));
});

it('saves a Chat Model without authoring any protocol overrides', async () => {
  const model = { ...cfg3Effective().document.models!.main,  };
  delete model.compat;
  const source = catalogSource('user', { models: { main: model } });
  const { writes } = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), { source, context: source });
  fireEvent.change(screen.getByLabelText('Model ID'), { target: { value: 'plain-chat' } });
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(writes).toHaveBeenCalledWith({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...model, id: 'plain-chat' } } }, 'r1'));
});

it('authors general Model Profiles as complete presets, moving model parameters into the first one', async () => {
  const original = cfg3Effective().document.models!.main;
  const main = { ...original, capabilities: { ...original.capabilities }, request_params: { temperature: 0.2 } };
  const source = catalogSource('user', { models: { main } });
  const { writes: write } = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), { source, context: source });
  fireEvent.click(screen.getByRole('button', { name: 'Add profile' }));
  fireEvent.change(screen.getByLabelText('New profile identity'), { target: { value: 'precise' } });
  fireEvent.keyDown(screen.getByLabelText('New profile identity'), { key: 'Enter' });
  const precise = within(screen.getByRole('group', { name: 'Profile precise' }));
  expect(JSON.parse(readJson(precise.getByLabelText('API parameters (JSON)')))).toEqual({ temperature: 0.2 });
  expect(precise.getByRole('button', { name: 'Format JSON: API parameters (JSON)' })).toBeTruthy();
  expect(precise.getByLabelText('Profile output limit (optional)')).toHaveProperty('value', '');
  const preciseValue = { max_output_tokens: 1024, request_params: { temperature: 0.1, top_p: 0.5, stop: ['\n', null], metadata: { tier: null } } };
  changeJson(precise.getByLabelText('API parameters (JSON)'), JSON.stringify(preciseValue.request_params));
  fireEvent.change(precise.getByLabelText('Profile output limit (optional)'), { target: { value: '1024' } });
  fireEvent.click(screen.getByRole('button', { name: 'Add profile' }));
  fireEvent.change(screen.getByLabelText('New profile identity'), { target: { value: 'creative' } });
  fireEvent.keyDown(screen.getByLabelText('New profile identity'), { key: 'Enter' });
  const creative = within(screen.getByRole('group', { name: 'Profile creative' }));
  expect(JSON.parse(readJson(creative.getByLabelText('API parameters (JSON)')))).toEqual({});
  changeJson(creative.getByLabelText('API parameters (JSON)'), '{"request_params":');
  fireEvent.click(screen.getByRole('button', { name: 'Profile precise' }));
  expect(readJson(screen.getByLabelText('API parameters (JSON)'))).toBe('{"request_params":');
  fireEvent.click(screen.getByRole('button', { name: 'Add profile' }));
  expect(screen.queryByLabelText('New profile identity')).toBeNull();
  const creativeValue = { request_params: { temperature: 1.3 } };
  changeJson(creative.getByLabelText('API parameters (JSON)'), JSON.stringify(creativeValue.request_params));
  fireEvent.click(screen.getByRole('button', { name: 'Profile precise' }));
  expect(JSON.parse(readJson(screen.getByLabelText('API parameters (JSON)')))).toEqual(preciseValue.request_params);
  expect(screen.getByLabelText('Profile output limit (optional)')).toHaveProperty('value', '1024');
  fireEvent.click(screen.getByRole('button', { name: 'Profile creative' }));
  expect(JSON.parse(readJson(screen.getByLabelText('API parameters (JSON)')))).toEqual(creativeValue.request_params);
  expect(screen.getByLabelText('Profile output limit (optional)')).toHaveProperty('value', '');
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  const { request_params: _, ...rest } = main;
  expect(write.mock.calls[0][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...rest, default_profile: 'precise', profiles: {
    precise: preciseValue,
    creative: creativeValue,
  } } } });
  fireEvent.click(screen.getByRole('button', { name: 'Delete profile precise' }));
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(write).toHaveBeenCalledTimes(2));
  expect(write.mock.calls[1][0]).toMatchObject({ mutation: { authored: { default_profile: 'creative', profiles: { creative: { request_params: { temperature: 1.3 } } } } } });
});


it('keeps automatically composed Agent controls out of settings', async () => {
  const controls = ['agent__spawn', 'agent__list', 'agent__send', 'agent__answer', 'agent__stop'];
  const source = workspaceSource();
  await renderEditor(toolsPage(source, {}, 'workspace', 'c1'), { source, context: source });
  expect(screen.queryByRole('checkbox')).toBeNull();
  for (const name of controls) expect(screen.queryByText(name)).toBeNull();
  // Issue #544 removed per-tool execution-policy authoring; Agent controls stay
  // out of both the whitelist and any obsolete policy card.
  expect(screen.queryByRole('button', { name: 'Advanced Tool policies' })).toBeNull();
  for (const name of controls) expect(screen.queryByRole('form', { name: `${name} policy` })).toBeNull();
  expect(screen.queryByRole('note', { name: 'Agent controls' })).toBeNull();
  cleanup();
  const composed = workspaceSource();
  composed.prospective_resources = {
    definitions: [], resource_diagnostics: [], agents: {}, workflows: {}, sources: {}, skills: [], skill_diagnostics: [],
    main: {
      identity: { kind: 'main' }, tools: [], tool_selection: {}, terminal: 'background', routes: { native: {}, registered: {}, sources: {} }, skills: [], agents: ['reviewer'], workflows: [], plugins: [], diagnostics: [],
      agent_controls: controls.map(name => ({ id: `tool-${name}`, name, origin: 'builtin' as const })),
    },
  };
  await renderEditor(toolsPage(composed, {}, 'workspace', 'c2'), { source: composed, context: composed });
  expect(screen.queryByRole('note', { name: 'Agent controls' })).toBeNull();
});

it('does not expose obsolete native or MCP execution-policy authoring', async () => {
  const context = workspaceSource();
  await renderEditor(<>{toolsPage(context, {}, 'workspace', 'p1')}</>, { source: context, context });
  expect(screen.queryByRole('button', { name: 'Advanced Tool policies' })).toBeNull();
  expect(screen.queryByRole('form', { name: 'bash policy' })).toBeNull();
  expect(screen.queryByRole('form', { name: 'MCP policy search' })).toBeNull();
  expect(screen.queryByRole('combobox', { name: /Exposure/ })).toBeNull();
});

function rootInspection(): AgentInspection {
  return {
    identity: { kind: 'main' }, tools: [], agent_controls: [], skills: [], agents: [], workflows: [], plugins: [], diagnostics: [],
    tool_selection: { mode: 'code_only', native: { read: 'direct', todo: 'code_mode', scheduler: 'direct', goal: 'direct' },
      sources: { search: { exposure: 'code_mode', selection: 'all', tool_exposure: { find: 'direct' } } } },
    terminal: 'background', routes: { native: {}, registered: {}, sources: {} },
  };
}

it('shows native pending sources, helper exceptions and mode-specific permission origins', async () => {
  const inspection = rootInspection();
  const resources = { owner: 'mcp_resources', configured: null, origin: 'automatic', direct: 'hidden_by_only', script: 'allowed' } as const;
  inspection.routes.sources.search = {
    exposure: 'code_mode', demand: 'lazy', status: 'pending', script: 'pending', tools: {}, resources,
    resource_tools: { read_mcp_resource: { ...resources, permissions: { plan: 'deny', automatic: 'ask', full_access: 'allow' },
      permission_origins: { plan: 'exact_tool', automatic: 'source', full_access: 'mode_default' } } },
  };
  await renderEditor(<EffectiveTools inspection={inspection} mode="plan" />);
  fireEvent.click(screen.getByText('Available tools'));
  const section = screen.getByText('search').closest('section')!;
  expect(section.textContent).toContain('Catalog pending');
  expect(section.textContent).toContain('Direct · Hidden by Code Mode Only');
  expect(section.textContent).toContain('Code Mode · Available');
  expect(section.textContent).toContain('read_mcp_resource');
  expect(section.textContent).toContain('Plan · Deny (Tool override)');
  expect(section.textContent).toContain('Automatic · Ask (Server)');
  expect(section.textContent).toContain('Full Access · Allow (Mode default)');
});

it('replaces default model intent on the Models page', async () => {
  const auxiliary = { mode: 'explicit' as const, model: 'summary' };
  const main = cfg3Effective().document.models!.main;
  const source = catalogSource('workspace', {
    providers: cfg3Source().user.authored!.providers,
    models: { main, other: { ...main, id: 'other' }, plain: { ...main, id: 'plain' } },
    agent: { model: {
      model: 'main', profile: 'quick', request_params: { temperature: .4 },
      max_output_tokens: { mode: 'limit', tokens: 4096 }, auxiliary,
    } },
  });
  const { writes: write } = await renderEditor(
    <AgentPage source={source} scope="workspace" config={{ document: source.workspace!.authored!, path: source.workspace!.path, revision: 'root-r1' }} models={['main', 'other', 'plain']}
      profiles={{ main: ['deep', 'quick'], other: ['quick', 'high'] }} />,
    { source, context: source });
  const model = within(screen.getByRole('form', { name: 'Default model' }));
  for (const label of ['Output limit', 'Request parameter overrides']) {
    expect(model.queryByLabelText(label, { exact: true })).toBeNull();
  }
  expect(model.getByRole('button', { name: 'Auxiliary models' })).toBeTruthy();
  await chooseOption('Profile', 'deep', model);
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(write).toHaveBeenLastCalledWith({ kind: 'config', mutation: { unit: 'root_model',
    authored: { model: 'main', profile: 'deep', auxiliary },
  } }, 'root-r1'));
  await chooseOption('Profile', 'quick', model);
  await chooseOption('Model', 'other', model);
  expect(model.getByRole('combobox', { name: /Profile$/ }).textContent).toContain('Model default profile');
  fireEvent.click(model.getByRole('combobox', { name: /Profile$/ }));
  expect(screen.queryByRole('option', { name: 'deep' })).toBeNull();
  const high = screen.getByRole('option', { name: 'high' });
  fireEvent.pointerDown(high);
  fireEvent.click(high);
  await chooseOption('Model', 'plain', model);
  expect(model.queryByRole('combobox', { name: /Profile$/ })).toBeNull();
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(write).toHaveBeenLastCalledWith({ kind: 'config', mutation: { unit: 'root_model',
    authored: { model: 'plain', auxiliary },
  } }, 'root-r1'));

  fireEvent.click(model.getByRole('button', { name: 'Auxiliary models' }));
  await chooseOption('Auxiliary model', 'other', model);
  await chooseOption('Auxiliary reasoning profile', 'Explicit profile', model);
  await chooseOption('Auxiliary profile', 'quick', model);
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(write).toHaveBeenLastCalledWith({ kind: 'config', mutation: { unit: 'root_model',
    authored: { model: 'plain',
      auxiliary: { mode: 'explicit', model: 'other', profile: { mode: 'explicit', id: 'quick' } } },
  } }, 'root-r1'));
});

it('previews personal instructions before the workspace draft and saves only the workspace revision', async () => {
  const source = workspaceSource();
  source.global_guidance = { path: '/user/.agents/AGENTS.md', revision: 'user', authored: 'Review carefully.' };
  source.workspace_guidance = { path: '/workspace/AGENTS.md', revision: 'project', authored: 'Run tests.' };
  const { writes } = await renderEditor(<AgentPage source={source} scope="workspace" models={[]} profiles={{}} />, { source, context: source });
  const personal = screen.getByText('Review carefully.');
  const project = screen.getByRole('textbox', { name: 'Workspace instructions' });
  expect(personal.compareDocumentPosition(project) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(screen.queryByRole('textbox', { name: 'Global instructions' })).toBeNull();
  fireEvent.change(project, { target: { value: 'Run integration tests.' } });
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(writes).toHaveBeenCalledWith({ kind: 'workspace_guidance', document: 'Run integration tests.' }, 'project'));
  expect(writes).toHaveBeenCalledTimes(1);
});

async function requestParameters() {
  const main = { ...cfg3Effective().document.models!.main, request_params: { temperature: 1, top_p: 0.5 } };
  const source = catalogSource('user', { models: { main } });
  const editor = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), { source, context: source });
  return { ...editor, main, input: screen.getByLabelText('Model request parameters') as HTMLElement };
}
const invalidJson = 'Not valid JSON. Nothing is saved until the text is one complete JSON object.';
const save = () => screen.getByRole('button', { name: 'Save Model main' }) as HTMLButtonElement;

it('keeps invalid Model parameters mounted until repaired before creating the first profile', async () => {
  const { writes, main, input } = await requestParameters();
  changeJson(input, '{"temperature":');
  fireEvent.click(screen.getByRole('button', { name: 'Add profile' }));
  expect(screen.queryByLabelText('New profile identity')).toBeNull();
  expect(screen.getByLabelText('Model request parameters')).toBe(input);
  expect(readJson(input)).toBe('{"temperature":');
  expect(jsonValidity(input).validity.valid).toBe(false);
  expect(screen.getByRole('alert').textContent).toBe(invalidJson);
  expect(writes).not.toHaveBeenCalled();
  changeJson(input, '{"temperature": 0.3}');
  fireEvent.click(screen.getByRole('button', { name: 'Add profile' }));
  fireEvent.change(screen.getByLabelText('New profile identity'), { target: { value: 'precise' } });
  fireEvent.keyDown(screen.getByLabelText('New profile identity'), { key: 'Enter' });
  expect(JSON.parse(readJson(screen.getByLabelText('API parameters (JSON)')))).toEqual({ temperature: 0.3 });
  fireEvent.click(save());
  const { request_params: _, ...rest } = main;
  await waitFor(() => expect(writes).toHaveBeenCalledWith({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: {
    ...rest, default_profile: 'precise', profiles: { precise: { request_params: { temperature: 0.3 } } },
  } } }, 'r1'));
});

it('a pasted object with nested values, arrays and null becomes the structured draft', async () => {
  const { writes: write, main, input } = await requestParameters();
  expect(readJson(input)).toBe('{\n  "temperature": 1,\n  "top_p": 0.5\n}');
  changeJson(input, '{"provider": {"order": ["a", "b"], "fallback": null}, "stop": [null, "\\n"], "seed": null}');
  expect(jsonValidity(input).validity.valid).toBe(true);
  fireEvent.click(save());
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  expect(write.mock.calls[0][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...main,
    request_params: { provider: { order: ['a', 'b'], fallback: null }, stop: [null, '\n'], seed: null } } } });
});

it('an actor-owned reset replaces a mounted JSON buffer, its error and its validity, and a later edit starts from it', async () => {
  const { writes: write, main, input } = await requestParameters();
  changeJson(input, '{"temperature": 2}');
  changeJson(input, '{"temperature": 2');
  expect(readJson(input)).toBe('{"temperature": 2');
  expect(screen.getByText(invalidJson)).toBeTruthy();
  expect(jsonValidity(input).validity.valid).toBe(false);
  fireEvent.click(screen.getByRole('button', { name: 'Reset form' }));
  await waitFor(() => expect((screen.getByRole('button', { name: 'Reset form' }) as HTMLButtonElement).disabled).toBe(true));
  expect(screen.getByLabelText('Model request parameters')).toBe(input);
  expect(readJson(input)).toBe('{\n  "temperature": 1,\n  "top_p": 0.5\n}');
  expect(screen.queryByText(invalidJson)).toBeNull();
  expect(jsonValidity(input).validity.valid).toBe(true);
  expect(jsonValidity(input).validationMessage).toBe('');
  expect(save().disabled).toBe(true);
  changeJson(input, readJson(input).replace('0.5', '0.25'));
  fireEvent.click(save());
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  expect(write.mock.calls[0][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...main, request_params: { temperature: 1, top_p: 0.25 } } } });
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(settle => { resolve = settle; });
  return { promise, resolve };
}
const canonical = '{\n  "temperature": 1,\n  "top_p": 0.5\n}';
async function ownedRequestParameters() {
  const main = { ...cfg3Effective().document.models!.main, request_params: { temperature: 1, top_p: 0.5 } };
  const source = catalogSource('user', { models: { main } });
  const reads: Array<ReturnType<typeof deferred<SourceSettings>>> = [];
  const writes: Array<ReturnType<typeof deferred<WriteOutcome>>> = [];
  const editor = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), {
    source, context: source,
    write: () => { const next = deferred<WriteOutcome>(); writes.push(next); return next.promise; },
    reread: () => { const next = deferred<SourceSettings>(); reads.push(next); return next.promise; },
  });
  const input = screen.getByLabelText('Model request parameters') as HTMLElement;
  const revision = (name: string, models: Record<string, unknown>) => {
    const next = sameRevision(catalogSource('user', { models }), name);
    return next;
  };
  const observe = async (next: SourceSettings) => {
    await act(async () => { editor.actor.send({ type: 'REFRESH' }); });
    await waitFor(() => expect(reads.length).toBeGreaterThan(0));
    await act(async () => { reads.shift()!.resolve(structuredClone(next)); });
    await waitFor(() => expect(editor.context().observation?.user.revision).toBe(next.user.revision));
    editor.rerender(modelDetail(next, 'user', next.user.revision, 'main'));
  };
  return { ...editor, main, input, revision, observe, reads, nativeWrites: writes };
}
function restored(input: HTMLElement, text = canonical) {
  expect(screen.getByLabelText('Model request parameters')).toBe(input);
  expect(readJson(input)).toBe(text);
  expect(screen.queryByRole('alert')).toBeNull();
  expect(input.getAttribute('aria-invalid')).not.toBe('true');
  expect(jsonValidity(input).validity.valid).toBe(true);
  expect(jsonValidity(input).validationMessage).toBe('');
}
function unparsed(input: HTMLElement, text = '{"temperature": 2') {
  changeJson(input, text);
  expect(readJson(input)).toBe(text);
  expect(screen.getByText(invalidJson)).toBeTruthy();
  expect(input.getAttribute('aria-invalid')).toBe('true');
  expect(jsonValidity(input).validity.valid).toBe(false);
}
const contextWindow = () => screen.getByLabelText('Context window') as HTMLInputElement;
const discardButton = () => screen.queryAllByRole('button', { name: 'Reset form' }).find(button => !(button as HTMLButtonElement).disabled) ?? null;

it('Discard resets unparsed JSON even when the discarded draft never changed request_params', async () => {
  const { writes: write, main, input } = await requestParameters();
  fireEvent.change(contextWindow(), { target: { value: '64000' } });
  unparsed(input);
  fireEvent.click(discardButton()!);
  await waitFor(() => expect(discardButton()).toBeNull());
  restored(input);
  expect(contextWindow().value).toBe(String(main.context_window));
  expect(save().disabled).toBe(true);
  changeJson(input, '{"temperature": 0.3}');
  fireEvent.click(save());
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  expect(write.mock.calls[0][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...main, request_params: { temperature: 0.3 } } } });
});

it('an unrelated source observation keeps unparsed JSON, and the explicit reviewed revision resets it', async () => {
  const { main, input, revision, observe, nativeWrites } = await ownedRequestParameters();
  unparsed(input);
  await observe(revision('r2', { main: { ...main, max_output_tokens: main.max_output_tokens - 1 } }));
  expect(readJson(input)).toBe('{"temperature": 2');
  expect(screen.getByText(invalidJson)).toBeTruthy();
  expect(jsonValidity(input).validity.valid).toBe(false);
  fireEvent.change(contextWindow(), { target: { value: '64000' } });
  unparsed(input, '{"top_p": ');
  await observe(revision('r3', { main: { ...main, max_output_tokens: main.max_output_tokens - 2 } }));
  expect(await screen.findByRole('button', { name: 'Use latest setting' })).toBeTruthy();
  expect(readJson(input)).toBe('{"top_p": ');
  fireEvent.click(screen.getByRole('button', { name: 'Use latest setting' }));
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Use latest setting' })).toBeNull());
  restored(input);
  expect(contextWindow().value).toBe('64000');
  expect(discardButton()).toBeTruthy();
  expect(nativeWrites).toHaveLength(0);
  changeJson(input, '{"temperature": 0.3}');
  fireEvent.click(save());
  await waitFor(() => expect(nativeWrites).toHaveLength(1));
});

it('the authoritative observation that settles a commit resets unparsed JSON even when request_params never changed', async () => {
  const { writes: write, main, input, revision, nativeWrites, reads, rerender } = await ownedRequestParameters();
  fireEvent.change(contextWindow(), { target: { value: '64000' } });
  fireEvent.click(save());
  await waitFor(() => expect(nativeWrites).toHaveLength(1));
  const committed = revision('r2', { main: { ...main, context_window: '64000' } });
  await act(async () => { nativeWrites[0]!.resolve({ acknowledgement: sourceReceipt(committed) }); });
  unparsed(input, '{"temperature": 3');
  await waitFor(() => expect(reads.length).toBeGreaterThan(0));
  await act(async () => { reads.shift()!.resolve(structuredClone(committed)); });
  rerender(modelDetail(committed, 'user', 'r2', 'main'));
  await waitFor(() => expect(readJson(input)).toBe(canonical));
  restored(input);
  expect(contextWindow().value).toBe('64000');
  expect(discardButton()).toBeNull();
  expect(write).toHaveBeenCalledTimes(1);
  changeJson(input, '{"temperature": 4}');
  fireEvent.click(save());
  await waitFor(() => expect(nativeWrites).toHaveLength(2));
  expect(write.mock.calls[1]).toEqual([{ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...main, context_window: '64000', request_params: { temperature: 4 } } } }, 'r2']);
});

it('an unrelated Model edit resubmits binary64-exact request parameters exactly as native emitted them', async () => {
  const emitted = '{"seed":9007199254740992,"floor":-9007199254740991,"big":10000000000000000000,"tiny":5.357830195732913e-76,"huge":1e300,"nested":{"list":[0.1,{"n":-2.5e-7}]}}';
  const main = { ...cfg3Effective().document.models!.main, request_params: JSON.parse(emitted) as Record<string, unknown> };
  const source = catalogSource('user', JSON.parse(JSON.stringify({ models: { main } })) as Record<string, unknown>);
  const { writes: write } = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), { source, context: source });
  fireEvent.change(screen.getByLabelText('Context window'), { target: { value: '64000' } });
  fireEvent.click(save());
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  const sent = JSON.stringify(write.mock.calls[0][0]);
  const params = (JSON.parse(sent) as { mutation: { authored: { request_params: unknown } } }).mutation.authored.request_params;
  expect(JSON.stringify(params)).toBe(JSON.stringify(JSON.parse(emitted)));
  for (const literal of ['9007199254740992', '-9007199254740991', '10000000000000000000', '5.357830195732913e-76', '1e+300', '0.1', '-2.5e-7'])
    expect(sent).toContain(literal);
});

const duplicate = (line: number, column: number) => `The JSON text repeats an object key at line ${line}, column ${column}.`;
const inexact = (line: number, column: number) => `The number at line ${line}, column ${column} cannot be kept exactly: rustX, the browser and providers read JSON numbers as IEEE 754 binary64 values, and this one would be rounded. Nothing is saved until it is changed.`;

it.each([
  ['{"budget":', invalidJson],
  ['[1, 2]', 'Request parameters must be a JSON object.'],
  ['null', 'Request parameters must be a JSON object.'],
  ['{"a": 1, "a": 2}', duplicate(1, 10)],
  ['{"outer": {"list": [{"k": 1, "k": 1}]}}', duplicate(1, 30)],
  ['{"sk-SECRET [x] \\"q\\"": 1, "sk-SECRET [x] \\"q\\"": 2}', duplicate(1, 28)],
  ['{"seed": 9007199254740993}', inexact(1, 10)],
  ['{\n  "a": [1.5, {"b": -9007199254740993}]\n}', inexact(2, 20)],
  ['{"t": 0.12345678901234567890}', inexact(1, 7)],
])('invalid text %s stays visible and diagnosed locally and never reaches the draft', async (text, diagnostic) => {
  const { writes: write, main, input } = await requestParameters();
  changeJson(input, text);
  expect(readJson(input)).toBe(text);
  expect(screen.getByText(diagnostic)).toBeTruthy();
  expect(jsonValidity(input).validationMessage).toBe(diagnostic);
  expect(jsonValidity(input).validity.valid).toBe(false);
  expect(save().disabled).toBe(true);
  expect((screen.getByRole('button', { name: 'Reset form' }) as HTMLButtonElement).disabled).toBe(true);
  changeJson(input, '{"budget": 32}');
  expect(readJson(input)).toBe('{"budget": 32}');
  expect(screen.queryByText(diagnostic)).toBeNull();
  expect(jsonValidity(input).validity.valid).toBe(true);
  fireEvent.click(save());
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  expect(write.mock.calls[0][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...main, request_params: { budget: 32 } } } });
});

it('whitespace and key order alone are not an edit and begin no draft', async () => {
  const { writes: write, input } = await requestParameters();
  changeJson(input, '{ "top_p" : 0.5,\n\n   "temperature":1 }');
  expect(readJson(input)).toBe('{ "top_p" : 0.5,\n\n   "temperature":1 }');
  expect(jsonValidity(input).validity.valid).toBe(true);
  expect(save().disabled).toBe(true);
  expect((screen.getByRole('button', { name: 'Reset form' }) as HTMLButtonElement).disabled).toBe(true);
  expect(write).not.toHaveBeenCalled();
});

it.each([['  ', false], ['{}', true]] as const)('blank optional parameters are absent, while an explicit empty object is authored: %j', async (text, present) => {
  const { writes: write, main, input } = await requestParameters();
  const { request_params: _, ...absent } = main;
  changeJson(input, text);
  fireEvent.click(save());
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  expect(write.mock.calls[0][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: present ? { ...absent, request_params: {} } : absent } });
});

it('a portaled Model editor closes its native fields when transport is lost, while its close control remains available', async () => {
  const source = catalogSource('user', { models: { main: cfg3Effective().document.models!.main } });
  const { actor, writes: write } = await renderEditor(modelDetail(source,'user','r1','main'), {source,context:source});
  const input = screen.getByLabelText('Model ID') as HTMLInputElement;
  fireEvent.change(input,{target:{value:'preserved-wire-id'}});
  await act(async () => actor.send({type:'TRANSPORT',connection:'disconnected',generation:1,publication:undefined}));
  expect(input.matches(':disabled')).toBe(true);
  expect(screen.getByText('Disconnected. Reconnect to edit or save.')).toBeTruthy();
  expect((screen.getByRole('button',{name:'Close'}) as HTMLButtonElement).disabled).toBe(false);
  expect(input.value).toBe('preserved-wire-id');
  expect(write).not.toHaveBeenCalled();
});


it.each([
  ['direct', 'direct', 'direct'], ['direct', 'disabled', 'disabled'], ['direct', 'code_mode', 'conflict'],
  ['hybrid', 'direct', 'both'], ['hybrid', 'disabled', 'disabled'], ['hybrid', 'code_mode', 'script'],
  ['code_only', 'direct', 'script'], ['code_only', 'disabled', 'disabled'], ['code_only', 'code_mode', 'script'],
] as const)('previews %s mode and %s exposure as %s', (mode, exposure, route) => {
  expect(previewRoute(mode, exposure)).toBe(route);
});

it('distinguishes actual declarations, pending routes and missing session evidence', async () => {
  const inspection = rootInspection();
  inspection.terminal = 'foreground';
  inspection.declared_direct = ['read'];
  for (const name of ['read', 'write', 'edit']) inspection.routes.native[name] = {
    owner: 'builtin', origin: 'configured', configured: 'direct', direct: 'allowed', script: name === 'edit' ? 'code_mode_off' : 'allowed',
  };
  await renderEditor(<EffectiveTools context="instance" inspection={inspection} />);
  expect(screen.getByText(/Foreground only/)).toBeTruthy();
  expect(screen.getByText(/^Available through Code Mode now/)).toBeTruthy();
  expect(screen.getByText(/^Direct calls start/)).toBeTruthy();
  expect(screen.getByText('Direct calls available')).toBeTruthy();
  await renderEditor(<EffectiveTools context="instance" inspection={rootInspection()} />);
  expect(screen.getByText(/Direct call availability unknown/)).toBeTruthy();
});


it.each([
  { before: undefined, actions: ['Inherit capabilities'], expected: [] },
  { before: [], actions: ['Inherit capabilities'], expected: undefined },
  { before: [], actions: ['Run terminal commands'], expected: ['terminal'] },
  { before: [], actions: ['Run terminal commands', 'Allow background jobs'], expected: ['terminal', 'background'] },
  { before: ['terminal', 'background'], actions: ['Run terminal commands'], expected: [] },
  { before: ['terminal'], actions: ['Use read-only preset'], expected: ['read'] },
  { before: ['read'], actions: ['Use inherited extensions'], expected: ['read', 'extensions'] },
] as const)('saves the authored capability set $expected after $actions', async ({ before, actions, expected }) => {
  const source = cfg3Source();
  const profile = { description: 'Review changes', instructions: 'Inspect files.' };
  source.agents = [{ name: 'reviewer', scope: 'user', source: { path: '/user/.agents/agents/reviewer.md', revision: 'r1',
    authored: { ...profile, capabilities: before && [...before] } } }];
  const { writes } = await renderEditor(<AgentEditor source={source} target={userSettingsTarget} onClose={noop} name="reviewer" />, { source, context: source });
  const capabilities = screen.getByRole('button', { name: 'Capabilities', expanded: false });
  fireEvent.click(capabilities);
  for (const name of actions) {
    const role = name === 'Inherit capabilities' ? 'switch' : name === 'Use read-only preset' ? 'button' : 'checkbox';
    fireEvent.click(await screen.findByRole(role, { name }));
  }
  expect(capabilities.textContent?.includes('Read-only')).toBe(expected?.length === 1 && expected[0] === 'read');
  if (!expected?.some(id => id === 'terminal')) expect(screen.queryByRole('checkbox', { name: 'Allow background jobs' })).toBeNull();
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).at(-1)!);
  await waitFor(() => expect(writes).toHaveBeenCalledTimes(1));
  expect(JSON.parse(JSON.stringify(writes.mock.calls[0][0]))).toEqual({ kind: 'agent', name: 'reviewer',
    authored: { ...profile, ...(expected && { capabilities: expected }) } });
});
