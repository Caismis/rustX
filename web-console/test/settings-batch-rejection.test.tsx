// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import type { Request1 } from '../../protocol/app-server/v95';
import { userSettingsTarget } from '../src/app/settings/projection';
import { openSettingsPage, settingsReady, SettingsSurface } from './settings-harness';
import { cfg3Client, cfg3Host } from './cfg3-fixture';
afterEach(cleanup);

type Write = Extract<Request1, { method: 'configuration/sourceWrite' }>;
const writes = (s: ReturnType<typeof cfg3Client>) =>
  s.request.mock.calls.filter(([op]) => op.method === 'configuration/sourceWrite').map(([op]) => op as Write);
const saveButton = () => screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement;

it('a page save that rejects one unit and commits the next still reports the rejection once settled', async () => {
  const s = cfg3Client(async op => {
    if (op.method === 'configuration/sourceWrite' && op.params.mutation.kind === 'config' && op.params.mutation.mutation.unit === 'model_timeout') {
      throw new Error('native rejected the timeout');
    }
  });
  render(<SettingsSurface client={s.client} target={userSettingsTarget} host={cfg3Host(s)} />);
  await settingsReady();
  await openSettingsPage('Advanced');
  fireEvent.change(screen.getByLabelText('Response start timeout (seconds)'), { target: { value: '19' } });
  fireEvent.change(screen.getByLabelText('Maximum concurrent subagents'), { target: { value: '7' } });
  fireEvent.click(saveButton());

  // Both independent units are submitted once each, the rejected one first.
  await waitFor(() => expect(writes(s)).toHaveLength(2));
  expect(writes(s).map(op => op.params.mutation.kind === 'config' && op.params.mutation.mutation.unit)).toEqual(['model_timeout', 'capacity']);
  await waitFor(() => expect(saveButton().disabled).toBe(false));

  // The settled page still identifies the rejected unit and keeps its draft.
  expect(screen.getByText(/native rejected the timeout/)).toBeTruthy();
  expect((screen.getByLabelText('Response start timeout (seconds)') as HTMLInputElement).value).toBe('19');
  expect(writes(s)).toHaveLength(2);
});
