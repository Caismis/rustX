import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { ForegroundToolExecution } from '../../protocol/app-server/v107';
import { ToolFileLinks } from '../src/app/workbench-previews';
import { nativeTool } from './native-tool-cases';
import { Tool } from '../src/app/agent/Tool';

afterEach(cleanup);

const script: ForegroundToolExecution = {
  occurrence: { locator: { type: 'by_message_id', message_id: 'm' }, block_index: 0 },
  block_index: 0, call_id: 'program', tool_id: 'tool-codemode', name: 'codemode',
  assembly_complete: true, committed_result_deferred: false,
  state: { type: 'running', arguments: '{"code":"await tools.read()"}', progress: { message: 'Waiting for a tool' } },
  code_mode: { total: 1, children: [{ sequence: 1, tool_id: 'tool-read', name: 'read', duration_ms: 0,
    state: { type: 'settled', status: { type: 'denied', reason: 'Permission required' } } }] },
};

it('keeps a waiting program quiet and allows a denied call without arguments to open independently', () => {
  render(<Tool tool={script}/>);
  const header = screen.getByRole('button', { name: /Code Mode.*Waiting for a tool/, expanded: false });
  expect(header.querySelector('[data-shimmer]')).toBeNull();
  fireEvent.keyDown(header, { key: 'Enter' });
  const children = within(screen.getByRole('list', { name: 'Child calls' }));
  expect(children.getByText('denied')).toBeTruthy();
  expect(children.getByText('0 ms')).toBeTruthy();
  fireEvent.click(children.getByRole('button', { name: /read/, expanded: false }));
  expect(children.getByText('Permission required')).toBeTruthy();
  expect(header.getAttribute('aria-expanded')).toBe('true');
});

it('shows a committed timeout and partial output even while the projected progress still says waiting', () => {
  render(<Tool tool={{ ...script, committed_result: { status: { type: 'timed_out' }, duration_ms: '2300',
    content: [{ type: 'text', text: 'Partial report' }] } }}/>);
  const header = screen.getByRole('button', { name: /Code Mode.*timed out.*2.3s/, expanded: true });
  expect(within(header).getByTitle('2300 ms')).toBeTruthy();
  expect(screen.getByText('Partial report')).toBeTruthy();
  expect(screen.getAllByRole('button', { name: 'Copy' })).toHaveLength(2);
});

it('identifies an external child Read by the parent and recorded sequence', () => {
  const path = '/external/report.txt', open = vi.fn();
  const child = nativeTool('tool-read', 'read', { path }, []);
  if (child.state.type !== 'settled') throw new Error('expected settled fixture');
  const tool = { ...script, code_mode: { total: 1, children: [{ sequence: 7, tool_id: 'tool-read', name: 'read',
    state: { type: 'settled' as const, status: { type: 'success' as const } }, arguments: child.state.arguments, result: child.state.result }] } };
  render(<ToolFileLinks.Provider value={open}><Tool tool={tool}/></ToolFileLinks.Provider>);
  fireEvent.keyDown(screen.getByRole('button', { name: /Code Mode.*Waiting for a tool/, expanded: false }), { key: 'Enter' });
  fireEvent.click(screen.getByTitle(path));
  expect(open).toHaveBeenCalledWith(expect.objectContaining({ path }), expect.objectContaining({ occurrence: script.occurrence, child_sequence: 7 }));
});

it('keeps peer delivery and query provenance visible without expanding raw JSON', () => {
  const rows = [
    ['send', { as: 'reply', message_id: 'msg_B', session_id: 'ses_B', delivery: 'queued' }],
    ['answer', { state: 'working', answers: [] }],
    ['answer', { state: 'idle', answers: [{ at: 1000, author: { kind: 'session', session_id: 'ses_C' }, text: 'Earlier result', truncated: true }] }],
  ] as const;
  render(<Tool tool={{ ...script, code_mode: { total: rows.length, children: rows.map(([method, value], index) => ({
    sequence: index + 1, tool_id: 'native.session__' + method, name: 'session__' + method, arguments: '{}',
    state: { type: 'settled', status: { type: 'success' } }, result: { duration_ms: '2', status: { type: 'success' }, content: [{ type: 'json', value }] },
  })) } }}/>);
  fireEvent.click(screen.getByRole('button', { name: /Code Mode.*Waiting for a tool/ }));
  const list = screen.getByRole('list', { name: 'Child calls' });
  expect(list.textContent).toContain('Reply · Queued · ses_B · msg_B');
  expect(list.textContent).toContain('Working · No final answers in this window.');
  expect(list.textContent).toContain('Preceding input · ses_C · Truncated');
  expect(list.querySelector('time')?.dateTime).toBe('1970-01-01T00:00:01.000Z');
  expect(list.textContent).toContain('Earlier result');
});

it('groups matching commands under the program description and discloses source and children independently', () => {
  const code = '// Read two values\nreturn 42';
  const commands = ['echo A', 'echo B'].map((command, index) => ({
    sequence: index + 1, name: 'bash', tool_id: 'tool-bash', arguments: JSON.stringify({ command }),
    state: { type: 'running' as const },
  }));
  const ui = render(<Tool tool={{ ...script, state: { type: 'running', arguments: JSON.stringify({ code }) },
    code_mode: { total: 2, children: commands } }}/>);
  const group = ui.getByRole('button', { name: /Run command.*×2.*Read two values/, expanded: false });
  fireEvent.click(group);
  const source = ui.getByRole('button', { name: 'Source code', expanded: false });
  const command = ui.getByRole('button', { name: /Run command.*echo B/, expanded: false });
  fireEvent.click(command);
  expect(source.getAttribute('aria-expanded')).toBe('false');
  fireEvent.click(source);
  expect(command.getAttribute('aria-expanded')).toBe('true');
  const wrap = ui.getByRole('button', { name: 'Wrap lines', pressed: true });
  fireEvent.click(wrap);
  expect(wrap.getAttribute('aria-pressed')).toBe('false');
  fireEvent.click(source);
  expect(command.getAttribute('aria-expanded')).toBe('true');
});

it('shows the recorded wall time for a zero-duration script receipt', () => {
  render(<Tool tool={{ ...script, committed_result: { status: { type: 'success' }, duration_ms: '0',
    content: [{ type: 'text', text: 'Wall time: 0.246 seconds\nOutput:' }] } }}/>);
  expect(screen.getByTitle('246 ms')).toBeTruthy();
});
