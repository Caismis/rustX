// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it } from 'vitest';
import type { SourceMutation } from '../../protocol/app-server/v96';
import { localeController } from '../src/locale/controller';
import { ConnectionController } from '../src/connection/controller';
import { userSettingsTarget } from '../src/app/settings/projection';
import { boundedSettings, Server } from './fixture';
import { cfg3Source } from './cfg3-data';
import { openSettingsNavigation, SettingsSurface } from './settings-harness';

// Advanced stages structured edits until its page Save. Neither leaving for
// Connection nor switching environment variables may lose a staged edit.
let server: Server;
beforeEach(() => { localStorage.clear(); server = new Server(); });
afterEach(() => { cleanup(); localeController.setLocale('en'); server.client.disconnect(); });

async function openAdvanced() {
  await server.connect();
  render(<SettingsSurface client={server.client} target={userSettingsTarget} navigation={openSettingsNavigation(userSettingsTarget, 'advanced')}
    connection={new ConnectionController(server.client)} host={undefined} />);
  await screen.findByRole('button', { name: 'Rescan configuration files' });
  await waitFor(() => expect(screen.getByLabelText<HTMLInputElement>('Response start timeout (seconds)').disabled).toBe(false));
}
const connectionShown = () => !!screen.queryByRole('region', { name: 'Connection Settings' });
const timeout = () => screen.getByLabelText<HTMLInputElement>('Response start timeout (seconds)');
const guardDialog = () => screen.getByRole('dialog', { name: 'Discard unsaved changes?' });

it('opening Connection with a staged Advanced edit asks first: Keep editing keeps the draft, Discard leaves', async () => {
  await openAdvanced();
  fireEvent.change(timeout(), { target: { value: '45' } });

  fireEvent.click(screen.getByRole('button', { name: 'Connection' }));
  expect(connectionShown()).toBe(false);
  await act(async () => fireEvent.click(within(guardDialog()).getByRole('button', { name: 'Keep editing' })));
  expect(connectionShown()).toBe(false);
  expect(timeout().value).toBe('45');

  fireEvent.click(screen.getByRole('button', { name: 'Connection' }));
  await act(async () => fireEvent.click(within(guardDialog()).getByRole('button', { name: 'Discard and leave' })));
  expect(connectionShown()).toBe(true);
  fireEvent.click(screen.getByRole('button', { name: /Back to Advanced/ }));
  await waitFor(() => expect(timeout().value).toBe(''));
});

it('edits, validates and clears decimal seconds in Chinese while preserving the sibling timeout', async () => {
  const source = cfg3Source();
  source.user.authored!.model_timeout_policy = { response_start_timeout_seconds: '120', stream_idle_timeout_seconds: '0.5' };
  let revision = 1;
  const written: SourceMutation[] = [];
  server.handlers.set('configuration/sourcesRead', () => ({ type: 'source_settings', projection: boundedSettings(source) }));
  server.handlers.set('configuration/sourceWrite', request => {
    if (request.method !== 'configuration/sourceWrite') throw Error('Expected a source write');
    const mutation = request.params.mutation;
    if (mutation.kind !== 'config' || mutation.mutation.unit !== 'model_timeout') throw Error('Expected model timeouts');
    written.push(mutation);
    source.user.authored!.model_timeout_policy = mutation.mutation.authored;
    source.user.revision = `user-${++revision}`;
    return { type: 'sources_written', revision: source.user.revision, configuration_revision: String(revision) };
  });
  await openAdvanced();
  act(() => localeController.setLocale('zh'));
  const start = screen.getByLabelText<HTMLInputElement>('首个响应超时（秒）');
  const idle = screen.getByLabelText<HTMLInputElement>('响应中断超时（秒）');
  const save = screen.getByRole('button', { name: '保存' });
  expect(start.value).toBe('120');
  expect(idle.value).toBe('0.5');
  for (const value of ['0', '-1', '0.0001', '9007199254740.993', '18446744073709551.615', '18446744073709551.616']) {
    fireEvent.change(start, { target: { value } });
    fireEvent.click(save);
    expect(start.getAttribute('aria-invalid')).toBe('true');
    expect(written).toHaveLength(0);
  }
  const unit = start.closest('form')!;
  for (const value of ['1.001', '0.001', '']) {
    fireEvent.change(start, { target: { value } });
    fireEvent.click(save);
    await waitFor(() => expect(source.user.authored!.model_timeout_policy).toEqual({
      response_start_timeout_seconds: value || null, stream_idle_timeout_seconds: '0.5',
    }));
    await waitFor(() => expect(unit.hasAttribute('data-draft')).toBe(false));
    expect(start.value).toBe(value);
    expect(idle.value).toBe('0.5');
  }
});

it('Save commits every staged environment value, including one whose variable is no longer selected', async () => {
  const source = cfg3Source();
  const written: SourceMutation[] = [];
  let revision = 1;
  server.handlers.set('configuration/sourcesRead', () => ({ type: 'source_settings', projection: boundedSettings(source) }));
  server.handlers.set('configuration/sourceWrite', request => {
    if (request.method !== 'configuration/sourceWrite') throw Error('Expected a source write');
    written.push(request.params.mutation);
    source.user.revision = `user-${++revision}`;
    return { type: 'sources_written', revision: source.user.revision, configuration_revision: String(revision) };
  });
  await openAdvanced();
  const stage = (name: string, value: string) => {
    fireEvent.change(screen.getByLabelText('Variable name'), { target: { value: name } });
    fireEvent.click(screen.getByRole('button', { name: 'Edit environment variable' }));
    const editor = screen.getByRole('group', { name: `Environment ${name}` });
    fireEvent.change(within(editor).getByLabelText('Value'), { target: { value } });
  };
  stage('SERVICE_A_TOKEN', 'a-secret');
  stage('SERVICE_B_TOKEN', 'b-secret');
  // The earlier staged value stays listed on the page its Save commits.
  expect(screen.getByRole('group', { name: 'Environment SERVICE_A_TOKEN' })).toBeTruthy();

  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(written).toHaveLength(2));
  expect(written).toEqual(expect.arrayContaining([
    { kind: 'config', mutation: { unit: 'environment', name: 'SERVICE_A_TOKEN', authored: 'a-secret' } },
    { kind: 'config', mutation: { unit: 'environment', name: 'SERVICE_B_TOKEN', authored: 'b-secret' } },
  ]));
});
