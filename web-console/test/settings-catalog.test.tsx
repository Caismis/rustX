import {openResourceModule} from './settings-harness';
// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { userSettingsTarget } from '../src/app/settings/projection';
import { cfg3Client, cfg3Host } from './cfg3-fixture';
import { chooseOption, openResourceRow, openSettingsPage, settingsReady, SettingsSurface } from './settings-harness';
afterEach(cleanup);

const writes = (s: ReturnType<typeof cfg3Client>) => s.request.mock.calls.flatMap(([op]) => op.method === 'configuration/sourceWrite' ? [op.params] : []);
async function catalog(s: ReturnType<typeof cfg3Client>) {
  s.source.user_mcp.authored = { search: { definition: { type: 'stdio', command: 'search-server' }, retained_env: [], retained_headers: [] } };
  render(<SettingsSurface client={s.client} target={userSettingsTarget} host={cfg3Host(s)}/>);
  await settingsReady();
  await openSettingsPage('Extensions');
  await openResourceModule('mcp');
}

it('catalog search filters by command and quick availability submits only the current scope selection', async () => {
  const s = cfg3Client();
  await catalog(s);
  fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'no-match' } });
  expect(screen.queryByRole('listitem', { name: 'search' })).toBeNull();
  fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'search-server' } });
  fireEvent.click(screen.getByRole('button', { name: 'Root Agent tool availability search' }));
  await chooseOption('Root Agent exposure for search', 'Direct');
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0]).toMatchObject({ target: { kind: 'user' }, expected_revision: 'user-1', mutation: { kind: 'config', mutation: { unit: 'source_tools', id: 'search', authored: { exposure: 'direct', selection: 'all' } } } });
});

it('scope menu preserves the resource category, and leaving a definition draft takes an explicit discard', async () => {
  const s = cfg3Client();
  await catalog(s);
  await openResourceRow('search');
  fireEvent.change(screen.getByLabelText('Command'), { target: { value: 'unsaved-server' } });
  fireEvent.click(screen.getByRole('button', { name: /^(Extensions|MCP servers|Back to list)$/ }));
  fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Discard and leave' }));
  fireEvent.click(screen.getByRole('tab',{name:'Workspace'}));
  fireEvent.click(screen.getByRole('button',{name:'Choose Workspace'}));
  fireEvent.click(await screen.findByRole('menuitem',{name:'A'}));
  await screen.findByRole('group',{name:'Installed'});
  fireEvent.click(screen.getByRole('tab',{name:'Global'}));
  await screen.findByRole('listitem',{name:'search'});
  await openResourceRow('search');
  expect((screen.getByLabelText('Command') as HTMLInputElement).value).toBe('search-server');
  expect(writes(s)).toHaveLength(0);
});

it('disabling a partially granted MCP source preserves the tool selection', async () => {
  const s = cfg3Client();
  s.source.user.authored!.agent = { tools: { sources: { search: { exposure: 'direct', selection: ['lookup'] } } } };
  await catalog(s);
  const card = within(screen.getByRole('listitem', { name: 'search' }));
  fireEvent.click(screen.getByRole('button', { name: 'Root Agent tool availability search' }));
  await chooseOption('Root Agent exposure for search', 'Disabled', card);
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0]?.mutation).toEqual({ kind: 'config', mutation: { unit: 'source_tools', id: 'search', authored: { exposure: 'disabled', selection: ['lookup'] } } });
});

it.each(['skill', 'agent'] as const)('%s quick selection preserves other names and writes the workspace override', async family => {
  const s = cfg3Client();
  const unit = family === 'skill' ? 'skills' : 'agents';
  s.source.workspace!.authored!.agent = { [unit]: ['existing'] };
  s.source.prospective_resources = { ...s.effective.resources, definitions: [{ family, name: 'helper', valid: true, location: { scope: 'workspace', path: '/workspace/.agents/helper' } }] };
  render(<SettingsSurface client={s.client} target={{ kind: 'workspace', id: 'A', displayName: 'A' }} host={cfg3Host(s)}/>);
  await settingsReady();
  await openSettingsPage('Extensions');
  await openResourceModule(family==='skill'?'skills':'subagents');
  fireEvent.click(within(screen.getByRole('listitem', { name: 'helper' })).getByRole('switch'));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0]).toMatchObject({ target: { kind: 'workspace', directory: '/workspace/A' }, expected_revision: 'workspace-1', mutation: { kind: 'config', mutation: { unit, authored: ['existing', 'helper'] } } });
});

it.each(['saved', 'rejected'])('keeps a collapsed MCP change visible until %s', async result => {
  let releaseWrite!: () => void;
  let releaseRead!: () => void;
  const write = new Promise<void>(resolve => { releaseWrite = resolve; });
  const read = new Promise<void>(resolve => { releaseRead = resolve; });
  let observing = false;
  let reading = false;
  const s = cfg3Client(async (op, source) => {
    if (op.method === 'configuration/sourceWrite') {
      await write;
      if (result === 'rejected') throw new Error('catalog rejected');
      source.user.authored!.agent = { tools: { sources: { search: { exposure: 'code_mode', selection: 'all' } } } };
      observing = true;
    } else if (op.method === 'configuration/sourcesRead' && observing) { reading = true; await read; }
  });
  await catalog(s);
  const row = within(screen.getByRole('listitem', { name: 'search' }));
  const toggle = row.getByRole('button', { name: 'Root Agent tool availability search' });
  const label = 'Root Agent exposure for search';
  fireEvent.click(toggle);
  await chooseOption(label, 'Code Mode');
  fireEvent.click(toggle);
  expect(row.getByText('Saving…').closest('[hidden]')).toBeNull();
  releaseWrite();
  if (result === 'saved') {
    await waitFor(() => expect(reading).toBe(true));
    expect(row.getByText('Saving…').closest('[hidden]')).toBeNull();
    releaseRead();
    await waitFor(() => expect(row.queryByText('Saving…')).toBeNull());
    fireEvent.click(toggle);
    expect(row.getByRole('combobox', { name: label }).textContent).toContain('Code Mode');
  } else {
    expect((await row.findByText(/catalog rejected/)).closest('[hidden]')).toBeNull();
    expect(row.getByRole('button', { name: 'Retry' })).toBeTruthy();
    expect(row.queryByText('Saving…')).toBeNull();
    fireEvent.click(toggle);
    expect(row.getByRole('combobox', { name: label })).toHaveProperty('disabled', true);
  }
  expect(writes(s)).toHaveLength(1);
});

it('MCP navigation, search and refresh stay passive; Test connection executes one definition', async () => {
  const s = cfg3Client();
  await catalog(s);
  expect(s.request.mock.calls.some(([op]) => op.method === 'mcp/probe')).toBe(false);
  await openResourceModule('mcp');
  fireEvent.change(screen.getByRole('searchbox'), {target:{value:'search'}});
  fireEvent.click(screen.getByRole('button', {name:'Refresh'}));
  await settingsReady();
  await openSettingsPage('General');
  await openResourceModule('mcp');
  expect(s.request.mock.calls.some(([op]) => op.method === 'mcp/probe')).toBe(false);
  fireEvent.click(screen.getByRole('button', {name:'Test connection search'}));
  await screen.findByRole('img', {name:/Connection test succeeded/});
  expect(s.request.mock.calls.filter(([op]) => op.method === 'mcp/probe')).toHaveLength(1);
  expect(writes(s)).toHaveLength(0);
});
