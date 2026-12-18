import { ToolInspectionContext } from '../src/app/agent/tool-inspection';
import { cleanup, fireEvent, render, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { ForegroundToolExecution } from '../../protocol/app-server/v100';
import { subagentToolDetails } from '../src/bindings/subagent-tool-details';
import { Tool } from '../src/app/agent/Tool';
import { DomainActivity } from '../src/app/agent/DomainActivity';
afterEach(cleanup);
const call = (name: string, input: unknown, result: unknown): ForegroundToolExecution => ({committed_result_deferred:false,occurrence:{locator:{type:'by_message_id' as const,message_id:'message'},block_index:0},assembly_complete:true,
  call_id: 'call', tool_id: `tool-${name}`, name, message_id: 'message', block_index: 0,
  state: { type: 'settled', arguments: JSON.stringify(input), result: { status: { type: 'success' }, duration_ms: "1", content: [{ type: 'json', value: result as never }] } },
});
it('creation is a start receipt, not the child terminal outcome', () => {
  const details = subagentToolDetails(call('subagent', { description: 'Inspect source tree', prompt: 'Inspect source' }, { agent_id: 'child', activation_id: 'first', status: 'running', agent: 'explore' }));
  expect(details.items).toEqual([{ agentId: 'child', name: 'Inspect source tree', text: 'Inspect source', status: 'common:subagents.started', tone: 'ongoing' }]);
});
it('list reads recorded owner status and description', () => {
  const details = subagentToolDetails(call('list_agents', {}, { running: 1, agents: [{ agent_id: 'a', agent: 'explore', description: 'First', status: 'inactive' }, { agent_id: 'b', agent: 'explore', description: 'Second', status: 'running' }] }));
  expect(details.count).toBe(2);
  expect(details.items.map(item => item.name)).toEqual(['First', 'Second']);
  expect(details.items.map(item => item.status)).toEqual(['common:subagents.inactive', 'common:subagents.active']);
});
it('wait distinguishes inactive from a successful or cancelled activation', () => {
  expect(subagentToolDetails(call('wait_agent', { agent_id: 'a' }, { agent_id: 'a', reason: 'no_activation' })).items[0]?.status).toBe('tools:wait.no_activation');
  expect(subagentToolDetails(call('wait_agent', { agent_id: 'a' }, { agent_id: 'a', reason: 'agent_completed', status: 'completed' })).items[0]?.status).toBe('common:state.succeeded');
  expect(subagentToolDetails(call('wait_agent', { agent_id: 'a' }, { agent_id: 'a', reason: 'agent_completed', status: 'cancelled' })).items[0]?.status).toBe('common:state.cancelled');
  expect(subagentToolDetails(call('interrupt_agent', { agent_id: 'a' }, { agent_id: 'a', outcome: 'stopped', background_job_ids: [] })).items[0]?.status).toBe('common:state.interrupted');
  for (const reason of ['message', 'user_input', 'timed_out']) {
    expect(subagentToolDetails(call('wait_agent', {}, { reason })).items[0]?.status).toBe('tools:wait.' + reason);
  }
});
it('message acceptance is a delivery receipt and incomplete arguments invent no receipt', () => {
  expect(subagentToolDetails(call('send_message', { agent_id: 'a', message: 'Check the source' }, { agent_id: 'a', activation_started: true })).items[0]?.status).toBe('common:subagents.accepted');
  const tool = call('subagent', {}, {}); tool.state = { type: 'assembled', arguments: '{' };
  expect(subagentToolDetails(tool)).toEqual({ target: undefined, task: undefined, items: [] });
});
it('expanded list keeps human details and delegates Inspect to the native occurrence owner', async () => {
  const tool = call('list_agents', {}, { running: 1, agents: [{ agent_id: 'a', agent: 'explore', description: 'Research', status: 'running' }] });
  const inspect = vi.fn(async () => {});
  const ui = render(<ToolInspectionContext value={inspect}><Tool tool={tool}/></ToolInspectionContext>);
  fireEvent.click(ui.getByRole('button', { name: /Agents/ }));
  expect(ui.getByText('Research')).toBeTruthy();
  expect(ui.getByText('Running')).toBeTruthy();
  fireEvent.click(ui.getByRole('button', { name: 'Inspect' }));
  expect(inspect).toHaveBeenCalledExactlyOnceWith({ occurrence: { locator: { type: 'by_message_id' as const, message_id: 'message' }, block_index: 0 }, call_id: 'call', tool_id: 'tool-list_agents' });
  await waitFor(() => expect(ui.getByRole('button', { name: 'Inspect' }).getAttribute('aria-busy')).toBe('false'));
  expect(ui.container.querySelector('pre')).toBeNull();
});
it('a standalone result without native navigation authority does not offer a misleading Inspect action', () => {
  const ui = render(<DomainActivity tool={call('list_agents', {}, { running: 0, agents: [] })}/>);
  fireEvent.click(ui.getByRole('button', { name: /Agents/ }));
  expect(ui.queryByRole('button', { name: 'Inspect' })).toBeNull();
  expect(ui.queryByRole('button', { name: 'View' })).toBeNull();
});
it('empty list is shown explicitly', () => {
  const ui = render(<DomainActivity tool={call('list_agents', {}, { running: 0, agents: [] })}/>);
  fireEvent.click(ui.getByRole('button', { name: /Agents/ }));
  expect(ui.getByText('No subagents')).toBeTruthy();
});

it('child delivery metadata remains readable when no child preview authority exists', async () => {
  const { PresentedFileCard } = await import('../src/presentation/attachments/PresentedFileCard');
  const ui = render(<PresentedFileCard file={{ key: 'child-report', name: 'report.md', path: '/child/report.md' }} actions={null}/>);
  expect(ui.getByText('report.md')).toBeTruthy();
  expect((ui.getByRole('button', { name: /report.md/ }) as HTMLButtonElement).disabled).toBe(true);
});
it('says the Agent continues after the wait expires', () => {
  const ui = render(<DomainActivity tool={call('wait_agent', { agent_id: 'child', timeout_seconds: 0.5 }, { agent_id: 'child', reason: 'timed_out', state: 'running' })}/>);
  fireEvent.click(ui.getByRole('button', { name: /Wait for activation/i }));
  expect(ui.container.textContent).toMatch(/Agent continues/i);
});

it.each([{}, { agent_id: 'child', state: 'inactive' }, { agent_id: 'child', state: 'stopping' }])('keeps wait timeouts neutral without a running activation %j', result => {
  const ui = render(<DomainActivity tool={call('wait_agent', {}, { ...result, reason: 'timed_out' })}/>);
  const row = ui.getByRole('button', { name: /Wait for activation/i });
  expect(row.textContent).toContain('Wait timed out.');
  fireEvent.click(row);
  expect(ui.container.textContent).not.toMatch(/Agent continues/i);
});

it('says the Job continues after the wait expires', () => {
  const ui = render(<DomainActivity tool={call('job_output', { job_id: 'job-1', wait: true, timeout_seconds: 0.5 }, { job: { id: "job-1", kind: "bash", status: 'running' }, timed_out: true })}/>);
  fireEvent.click(ui.getByRole('button', { name: /Job status/i }));
  expect(ui.container.textContent).toMatch(/Job continues/i);
});

it('shows confirmed results only for inactive agents and preserves interrupted waits', () => {
  const last_result = { status: 'failed', summary: 'Build failed' };
  const details = subagentToolDetails(call('list_agents', {}, { agents: [
    { agent_id: 'a', status: 'inactive', last_result },
    { agent_id: 'b', status: 'running', last_result },
  ] }));
  expect(details.items[0]).toMatchObject({ status: 'common:state.failed', text: 'Build failed', tone: 'error' });
  expect(details.items[1]?.status).toBe('common:subagents.active');
  expect(details.items[1]?.text).toBeUndefined();
  expect(subagentToolDetails(call('wait_agent', {}, { reason: 'agent_completed', status: 'interrupted', agent_id: 'a' })).items[0])
    .toMatchObject({ agentId: 'a', status: 'common:state.interrupted', tone: 'warning' });
});
