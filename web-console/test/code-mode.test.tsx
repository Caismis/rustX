import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { ForegroundToolExecution } from '../../protocol/app-server/v103';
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
