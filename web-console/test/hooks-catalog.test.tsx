// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import type { MethodResult } from '../../protocol/app-server/v107';
import { HooksPage } from '../src/app/resources/HooksPage';
import { chooseCossOption } from './coss-select';
import { cfg3Client } from './cfg3-fixture';
import { RpcFailure } from '../src/client/errors';

afterEach(cleanup);

it('drops a previous Session catalog reply and issues only read requests when opening Hooks', async () => {
  const pending = new Map<string, (value: MethodResult) => void>();
  const subject = cfg3Client(async (operation) => {
    if (operation.method !== 'hooks/list') throw Error('unexpected resource operation');
    return new Promise<MethodResult>((resolve) => pending.set(operation.params.execution_session!, resolve));
  });
  const result = (id: string): MethodResult => ({
    type: 'hook_catalog',
    rules: [
      {
        revision: 'r1',
        id,
        phase: 'stop',
        handler: 'command',
        source: 'workspace',
        source_file: `/client/two/.rustx/hooks/${id}.hook.toml`,
        status: 'missing_grant',
      },
    ],
  });
  const ui = render(<HooksPage client={subject.client} session={{ id: 'first', cwd: '/client/one' }} />);
  await waitFor(() => expect(pending.has('first')).toBe(true));
  ui.rerender(<HooksPage client={subject.client} session={{ id: 'second', cwd: '/client/two' }} />);
  await waitFor(() => expect(pending.has('second')).toBe(true));
  await act(async () => pending.get('first')!(result('obsolete')));
  expect(screen.queryByText('obsolete')).toBeNull();
  await act(async () => pending.get('second')!(result('second-rule')));
  const rule = screen.getByRole('button', { name: 'second-rule' });
  expect(rule).toBeTruthy();
  expect(screen.getByRole('switch', { name: 'second-rule' }).getAttribute('aria-checked')).toBe('true');
  expect(screen.getByText('Approval required')).toBeTruthy();
  expect(subject.request.mock.calls.every(([request]) => request.method === 'hooks/list')).toBe(true);
});

it('shows an empty User catalog and an unavailable Workspace without issuing a Workspace read', async () => {
  const subject = cfg3Client(async (operation) => {
    if (operation.method !== 'hooks/list' || operation.params.target.kind !== 'user') throw Error('unexpected read');
    return { type: 'hook_catalog', rules: [] };
  });
  render(<HooksPage client={subject.client} />);
  expect(await screen.findByText('No hooks configured in this scope.')).toBeTruthy();
  const scopes = within(screen.getByRole('group', { name: 'Resource scope' })).getAllByRole('button');
  expect(scopes.map(button => button.textContent)).toEqual(['Workspace', 'Global']);
  expect(screen.getByRole('button', { name: 'New hook' }).textContent).toBe('New');
  const reads = subject.request.mock.calls.length;
  fireEvent.click(screen.getByRole('button', { name: 'Workspace' }));
  expect(screen.getByText('Hook catalog unavailable for this scope.')).toBeTruthy();
  expect(subject.request.mock.calls.length).toBe(reads);
});

it('shows the bounded native source diagnostic when a hook file is invalid', async () => {
  const diagnostic =
    '/home/user/.config/rustx/hooks/invalid.hook.toml: invalid hook source; check schema, rule identity and handler fields';
  const subject = cfg3Client(async (operation) => {
    if (operation.method !== 'hooks/list') throw Error('unexpected resource operation');
    throw new RpcFailure({ code: -32602, message: diagnostic, data: { kind: 'invalid_params' } });
  });
  render(<HooksPage client={subject.client} />);
  expect(await screen.findByText(diagnostic)).toBeTruthy();
  expect(screen.getByText('Hook catalog unavailable for this scope.')).toBeTruthy();
});

it.each([
  ['Before a model request', 'before_model_request'],
  ['After an attempt completes', 'after_run'],
] as const)('saves %s without a tool selector', async (label, phase) => {
  let saved = false;
  const subject = cfg3Client(async (operation) => {
    if (operation.method === 'hooks/list') return { type: 'hook_catalog', rules: saved ? [{
      id: 'memory', phase, handler: 'command', revision: 'v1', source: 'user', status: 'active', source_file: '/hooks/memory.toml',
    }] : [] };
    if (operation.method === 'hooks/write') {
      saved = true;
      return { type: 'hook_written' };
    }
    throw Error('unexpected operation');
  });
  render(<HooksPage client={subject.client} />);
  await screen.findByText('No hooks configured in this scope.');
  fireEvent.click(screen.getByRole('button', { name: 'New hook' }));
  fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'memory' } });
  fireEvent.change(screen.getByLabelText('Command'), { target: { value: './memory' } });
  await chooseCossOption(screen.getByRole('combobox', { name: 'Phase' }), label);
  expect(screen.queryByLabelText('Tool selector')).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await screen.findByRole('button', { name: 'memory' });
  expect(screen.getByText(label, { exact: false })).toBeTruthy();
  expect(subject.request.mock.calls[1][0]).toMatchObject({
    method: 'hooks/write', params: { action: { kind: 'save', rule: { phase } } },
  });
});

it('retains arguments and both handler drafts after a rejected create', async () => {
  const subject = cfg3Client(async (operation) => {
    if (operation.method === 'hooks/list') return { type: 'hook_catalog', rules: [] };
    throw Error('rejected');
  });
  render(<HooksPage client={subject.client} />);
  await screen.findByText('No hooks configured in this scope.');
  const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
  const fill = (name: string, value: string) => fireEvent.change(screen.getByLabelText(name), { target: { value } });
  click('New hook');
  fill('Name', 'review');
  fill('Command', './review');
  click('Add argument');
  fill('Argument 1', 'echo one\necho two');
  click('MCP tool');
  fill('MCP server', 'audit');
  fill('Tool', 'record');
  fill('Arguments (JSON object)', '[]');
  click('Save');
  expect(screen.getByRole('alert').textContent).toContain('JSON object');
  fireEvent.change(screen.getByRole('textbox', { name: 'Arguments (JSON object)' }), { target: { value: '{"account":9007199254740993}' } });
  click('Save');
  expect(screen.getByRole('alert').textContent).toContain('precision');
  expect(subject.request.mock.calls.some(([request]) => request.method === 'hooks/write')).toBe(false);
  click('Local command');
  click('Save');
  await screen.findByText(/Change failed/);
  expect(subject.request.mock.calls.at(-1)?.[0]).toMatchObject({
    method: 'hooks/write',
    params: {
      expected_revision: '',
      target: { kind: 'user' },
      action: { kind: 'save', rule: { id: 'review', handler: { type: 'command', argv: ['./review', 'echo one\necho two'] } } },
    },
  });
  expect((screen.getByLabelText('Argument 1') as HTMLTextAreaElement).value).toBe('echo one\necho two');
  click('MCP tool');
  expect(screen.getByDisplayValue('audit')).toBeTruthy();
});

it('reviews workspace authorization from the menu independently of the switch', async () => {
  const grant = { workspace: '/project', rule_id: 'verify', execution_digest: 'digest' };
  const subject = cfg3Client(async (operation) => {
    if (operation.method === 'hooks/list')
      return {
        type: 'hook_catalog',
        rules: [
          {
            id: 'verify',
            phase: 'stop',
            handler: 'command',
            source: 'workspace',
            source_file: '/project/verify.hook.toml',
            revision: 'v1',
            status: 'missing_grant',
          },
        ],
      };
    if (operation.method === 'hooks/read')
      return {
        type: 'hook_detail',
        revision: 'v1',
        grant,
        rule: { id: 'verify', phase: 'stop', deadline_seconds: '2', handler: { type: 'command', argv: ['./verify'] } },
      };
    return { type: 'hook_written' };
  });
  render(<HooksPage client={subject.client} session={{ id: 'first', cwd: '/project' }} />);
  fireEvent.click(await screen.findByRole('button', { name: 'Actions for verify' }));
  fireEvent.click(await screen.findByRole('menuitem', { name: 'Review authorization' }));
  const confirm = await screen.findByRole('button', { name: 'Allow' });
  expect(subject.request.mock.calls).toHaveLength(2);
  fireEvent.click(confirm);
  await waitFor(() => expect(subject.request.mock.calls).toHaveLength(4));
  expect(subject.request.mock.calls[2][0]).toMatchObject({
    method: 'hooks/write',
    params: { id: 'verify', execution_session: 'first', expected_revision: 'v1', action: { kind: 'authorize', grant } },
  });
  expect((await screen.findByRole('switch')).getAttribute('aria-checked')).toBe('true');
});

it('drops a delayed detail even after switching away and back to the original workspace', async () => {
  let settle!: (value: MethodResult) => void;
  const subject = cfg3Client(async (operation) => {
    if (operation.method === 'hooks/read')
      return new Promise<MethodResult>((resolve) => {
        settle = resolve;
      });
    return {
      type: 'hook_catalog',
      rules: [
        {
          id: 'verify',
          phase: 'stop',
          handler: 'command',
          source: 'workspace',
          source_file: '/project/verify.hook.toml',
          revision: 'v1',
          status: 'active',
        },
      ],
    };
  });
  const page = (id: string) => <HooksPage client={subject.client} session={{ id, cwd: '/project' }} />;
  const ui = render(page('first'));
  fireEvent.click(await screen.findByRole('button', { name: 'verify' }));
  ui.rerender(page('second'));
  ui.rerender(page('first'));
  await act(async () =>
    settle({
      type: 'hook_detail',
      revision: 'v1',
      rule: { id: 'verify', phase: 'stop', deadline_seconds: '2', handler: { type: 'command', argv: ['./verify'] } },
    }),
  );
  expect(screen.queryByText('Edit hook')).toBeNull();
  expect(await screen.findByRole('button', { name: 'verify' })).toBeTruthy();
});

it.each(['missing_grant', 'target_changed', 'verification_required'] as const)('pauses a %s rule without granting access', async (status) => {
  const subject = cfg3Client(async (operation) => {
    if (operation.method === 'hooks/write') return { type: 'hook_written' };
    return {
      type: 'hook_catalog',
      rules: [
        {
          id: 'review',
          phase: 'stop',
          handler: 'command',
          source: 'workspace',
          source_file: '/project/review.hook.toml',
          revision: 'v1',
          status,
        },
      ],
    };
  });
  render(<HooksPage client={subject.client} session={{ id: 'first', cwd: '/project' }} />);
  const toggle = await screen.findByRole('switch');
  expect(toggle.getAttribute('aria-checked')).toBe('true');
  fireEvent.click(toggle);
  await waitFor(() => expect(subject.request.mock.calls).toHaveLength(3));
  expect(subject.request.mock.calls[1][0]).toMatchObject({
    method: 'hooks/write',
    params: { id: 'review', expected_revision: 'v1', action: { kind: 'set_enabled', enabled: false } },
  });
});

it('loads MCP tools only on request and saves the selected tool and exact timeout', async () => {
  const subject = cfg3Client(async (operation) => {
    if (operation.method === 'hooks/list') return { type: 'hook_catalog', rules: [] };
    if (operation.method === 'tools/catalog') {
      const listing = operation.params.source === 'audit';
      return { type: 'workflow_tool_catalog', catalog: { sources: [{
        source_id: 'audit', scope: 'user', kind: 'mcp', state: listing ? 'listed' : 'pending',
        tools: listing ? [{ name: 'record', description: '', input_schema: {}, result: { type: 'text' } }] : [],
      }] } };
    }
    if (operation.method === 'hooks/write') return { type: 'hook_written' };
    throw Error('unexpected operation');
  });
  render(<HooksPage client={subject.client} />);
  await screen.findByText('No hooks configured in this scope.');
  const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
  const fill = (name: string, value: string) => fireEvent.change(screen.getByLabelText(name), { target: { value } });
  click('New hook');
  fill('Name', 'review');
  click('MCP tool');
  fireEvent.focus(screen.getByLabelText('MCP server'));
  await waitFor(() => expect(document.querySelector('#hook-servers option')?.getAttribute('value')).toBe('audit'));
  fill('MCP server', 'audit');
  expect(subject.request.mock.calls).toHaveLength(2);
  click('Load tool catalog');
  await waitFor(() => expect(document.querySelector('#hook-targets option')?.getAttribute('value')).toBe('record'));
  fill('Tool', 'record');
  click('Advanced settings');
  await screen.findByLabelText('Timeout (seconds)');
  fill('Timeout (seconds)', '1.250');
  click('Save');
  await screen.findByText('No hooks configured in this scope.');
  expect(subject.request.mock.calls[3][0]).toMatchObject({
    method: 'hooks/write',
    params: { action: { kind: 'save', rule: { deadline_seconds: '1.25', handler: { type: 'mcp_tool', server: 'audit', tool: 'record' } } } },
  });
});

it('filters by enabled state even when a workspace hook still needs approval', async () => {
  const subject = cfg3Client(async () => ({
    type: 'hook_catalog',
    rules: (['active', 'missing_grant', 'disabled'] as const).map((status) => ({
      id: status, status, enabled: status !== 'disabled', revision: 'v1', phase: 'stop', handler: 'command',
      source: 'workspace', source_file: `/project/.agents/hooks/${status}.toml`,
    })),
  }));
  render(<HooksPage client={subject.client} session={{ id: 'first', cwd: '/project' }} />);
  await screen.findByRole('switch', { name: 'active' });
  expect(screen.getByRole('group', { name: 'Filter by enabled state' })).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Enabled' }));
  expect(screen.getByRole('switch', { name: 'active' })).toBeTruthy();
  expect(screen.getByRole('switch', { name: 'missing_grant' })).toBeTruthy();
  expect(screen.getByText('Approval required')).toBeTruthy();
  expect(screen.queryByRole('switch', { name: 'disabled' })).toBeNull();
});
