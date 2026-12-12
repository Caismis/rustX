// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import type { MethodResult } from '../../protocol/app-server/v90';
import { HooksPage } from '../src/app/resources/HooksPage';
import { cfg3Client } from './cfg3-fixture';
import { RpcFailure } from '../src/client/errors';

afterEach(cleanup);

it('drops a previous Session catalog reply and issues only read requests when opening Hooks', async () => {
  const pending = new Map<string, (value: MethodResult) => void>();
  const subject = cfg3Client(async operation => {
    if (operation.method !== 'hooks/list') throw Error('unexpected resource operation');
    return new Promise<MethodResult>(resolve => pending.set(operation.params.execution_session!, resolve));
  });
  const result = (id: string): MethodResult => ({
    type: 'hook_catalog', rules: [{ id, phase: 'stop', handler: 'command', source: 'workspace', source_file: `/client/two/.rustx/hooks/${id}.hook.toml`, status: 'missing_grant' }],
  });
  const ui = render(<HooksPage client={subject.client} session={{ id: 'first', cwd: '/client/one' }} />);
  await waitFor(() => expect(pending.has('first')).toBe(true));
  ui.rerender(<HooksPage client={subject.client} session={{ id: 'second', cwd: '/client/two' }} />);
  await waitFor(() => expect(pending.has('second')).toBe(true));
  await act(async () => pending.get('first')!(result('obsolete')));
  expect(screen.queryByText('obsolete')).toBeNull();
  await act(async () => pending.get('second')!(result('second-rule')));
  expect(screen.getByText('second-rule')).toBeTruthy();
  const source = screen.getByLabelText('/client/two/.rustx/hooks/second-rule.hook.toml');
  expect(source.textContent).toBe('second-rule.hook.toml');
  expect(source.getAttribute('title')).toBe('/client/two/.rustx/hooks/second-rule.hook.toml');
  expect(screen.getByText('Disabled · User grant required')).toBeTruthy();
  expect(subject.request.mock.calls.every(([request]) => request.method === 'hooks/list')).toBe(true);
});

it('shows an empty User catalog and an unavailable Workspace without issuing a Workspace read', async () => {
  const subject = cfg3Client(async operation => {
    if (operation.method !== 'hooks/list' || operation.params.target.kind !== 'user') throw Error('unexpected read');
    return { type: 'hook_catalog', rules: [] };
  });
  render(<HooksPage client={subject.client}/>);
  expect(await screen.findByText('No hooks configured in this scope.')).toBeTruthy();
  const reads = subject.request.mock.calls.length;
  fireEvent.click(screen.getByRole('button', { name: 'Workspace' }));
  expect(screen.getByText('Hook catalog unavailable for this scope.')).toBeTruthy();
  expect(subject.request.mock.calls.length).toBe(reads);
});


it('shows the bounded native source diagnostic when a hook file is invalid', async () => {
  const diagnostic = '/home/user/.config/rustx/hooks/invalid.hook.toml: invalid hook source; check schema, rule identity and handler fields';
  const subject = cfg3Client(async operation => {
    if (operation.method !== 'hooks/list') throw Error('unexpected resource operation');
    throw new RpcFailure({ code: -32602, message: diagnostic, data: { kind: 'invalid_params' } });
  });
  render(<HooksPage client={subject.client} />);
  expect(await screen.findByText(diagnostic)).toBeTruthy();
  expect(screen.getByText('Hook catalog unavailable for this scope.')).toBeTruthy();
});
