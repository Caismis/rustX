// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it } from 'vitest';
import type { SourceMutation } from '../../protocol/app-server/v92';
import { ConnectionController } from '../src/connection/controller';
import { userSettingsTarget } from '../src/app/settings/projection';
import { boundedSettings, Server } from './fixture';
import { cfg3Source } from './cfg3-data';
import { openSettingsNavigation, SettingsSurface } from './settings-harness';

// Advanced stages structured edits until its page Save. Neither leaving for
// Connection nor switching environment variables may lose a staged edit.
let server: Server;
beforeEach(() => { localStorage.clear(); server = new Server(); });
afterEach(() => { cleanup(); server.client.disconnect(); });

async function openAdvanced() {
  await server.connect();
  render(<SettingsSurface client={server.client} target={userSettingsTarget} navigation={openSettingsNavigation(userSettingsTarget, 'advanced')}
    connection={new ConnectionController(server.client)} host={undefined} />);
  await screen.findByRole('button', { name: 'Rescan configuration files' });
  await waitFor(() => expect(screen.getByLabelText<HTMLInputElement>('Response start timeout (ms)').disabled).toBe(false));
}
const connectionShown = () => !!screen.queryByRole('region', { name: 'Connection Settings' });
const timeout = () => screen.getByLabelText<HTMLInputElement>('Response start timeout (ms)');
const guardDialog = () => screen.getByRole('dialog', { name: 'Discard unsaved changes?' });

it('opening Connection with a staged Advanced edit asks first: Keep editing keeps the draft, Discard leaves', async () => {
  await openAdvanced();
  fireEvent.change(timeout(), { target: { value: '45000' } });

  fireEvent.click(screen.getByRole('button', { name: 'Connection' }));
  expect(connectionShown()).toBe(false);
  await act(async () => fireEvent.click(within(guardDialog()).getByRole('button', { name: 'Keep editing' })));
  expect(connectionShown()).toBe(false);
  expect(timeout().value).toBe('45000');

  fireEvent.click(screen.getByRole('button', { name: 'Connection' }));
  await act(async () => fireEvent.click(within(guardDialog()).getByRole('button', { name: 'Discard and leave' })));
  expect(connectionShown()).toBe(true);
  fireEvent.click(screen.getByRole('button', { name: /Back to Advanced/ }));
  await waitFor(() => expect(timeout().value).toBe(''));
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
