// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { workspaceSettingsTarget } from '../src/app/settings/projection';
import { OutcomeUncertain } from '../src/client/errors';
import { cfg3Client, cfg3Host } from './cfg3-fixture';
import { followGlobalSettings, openSettingsPage, settingsReady, SettingsSurface } from './settings-harness';

afterEach(cleanup);

it('restores the workspace editor after abandoning an uncertain reset', async () => {
  let writes = 0;
  const subject = cfg3Client(async op => {
    if (op.method === 'configuration/sourceWrite') {
      writes++;
      throw new OutcomeUncertain();
    }
  });
  const port = process.env.WITNESS_PAGE === 'Advanced';
  subject.source.workspace!.authored = port
    ? { agent: { context: { time: { enabled: true } } } }
    : { approval_mode: 'automatic' };
  render(<SettingsSurface client={subject.client} target={workspaceSettingsTarget('A', 'A')}
    host={subject.host ??= cfg3Host(subject)} />);
  await settingsReady();
  await openSettingsPage(process.env.WITNESS_PAGE!);
  const editor = () => screen.queryByRole('form', { name: port ? 'Context' : 'Approval mode' });
  expect(editor()).toBeTruthy();
  followGlobalSettings();
  fireEvent.click(screen.getByRole('button', { name: 'Clear workspace overrides' }));
  const review = await screen.findByRole('button', { name: process.env.WITNESS_REVIEW! });
  await waitFor(() => expect(review).toHaveProperty('disabled', false));
  expect(editor()).toBeNull();
  fireEvent.click(review);
  await waitFor(() => expect(editor() !== null, 'workspace editor missing after review').toBe(true));
  expect(screen.getByRole('switch', { name: 'Follow global settings' }).getAttribute('aria-checked')).toBe('false');
  expect(writes).toBe(1);
});
