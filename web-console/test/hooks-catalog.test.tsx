// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { act, cleanup, render, screen, waitFor } from '@testing-library/react';
import type { MethodResult } from '../../protocol/app-server/v84';
import { HooksPage } from '../src/app/resources/HooksPage';
import { cfg3Client } from './cfg3-fixture';

afterEach(cleanup);

it('drops a previous Session catalog reply and issues only read requests when opening Hooks', async () => {
  const pending = new Map<string, (value: MethodResult) => void>();
  const subject = cfg3Client(async operation => {
    if (operation.method !== 'hooks/list') throw Error('unexpected resource operation');
    return new Promise<MethodResult>(resolve => pending.set(operation.params.execution_session!, resolve));
  });
  const result = (id: string): MethodResult => ({
    type: 'hook_catalog', rules: [{ id, phase: 'stop', handler: 'command', source: 'workspace', status: 'missing_grant' }],
  });
  const ui = render(<HooksPage client={subject.client} session={{ id: 'first', cwd: '/client/one' }} />);
  await waitFor(() => expect(pending.has('first')).toBe(true));
  ui.rerender(<HooksPage client={subject.client} session={{ id: 'second', cwd: '/client/two' }} />);
  await waitFor(() => expect(pending.has('second')).toBe(true));
  await act(async () => pending.get('first')!(result('obsolete')));
  expect(screen.queryByText('obsolete')).toBeNull();
  await act(async () => pending.get('second')!(result('second-rule')));
  expect(screen.getByText('second-rule')).toBeTruthy();
  expect(subject.request.mock.calls.every(([request]) => request.method === 'hooks/list')).toBe(true);
});
