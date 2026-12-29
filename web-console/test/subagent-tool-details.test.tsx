import { ToolInspectionContext } from '../src/app/agent/tool-inspection';
import { cleanup, fireEvent, render, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { ForegroundToolExecution } from '../../protocol/app-server/v108';
import { subagentToolDetails } from '../src/bindings/subagent-tool-details';
import { Tool } from '../src/app/agent/Tool';
import { DomainActivity } from '../src/app/agent/DomainActivity';
afterEach(cleanup);
const call = (name: string, input: unknown, result: unknown): ForegroundToolExecution => ({committed_result_deferred:false,occurrence:{locator:{type:'by_message_id' as const,message_id:'message'},block_index:0},assembly_complete:true,
  call_id: 'call', tool_id: `tool-${name}`, name, message_id: 'message', block_index: 0,
  state: { type: 'settled', arguments: JSON.stringify(input), result: { status: { type: 'success' }, duration_ms: "1", content: [{ type: 'json', value: result as never }] } },
});
const activation = {
  agent_id: 'explore_1', activation_id: 'a1', instance_id: 'agent-worker', child_conversation_id: 'child-conversation',
  native_activation_id: 'activation-a', profile: 'explore', once: false, status: 'running',
};

it('records a task once and invents no receipt for incomplete arguments', () => {
  const tool = call('agent__spawn', { task: 'Inspect source' }, activation);
  expect(subagentToolDetails(tool)).toMatchObject({ task: 'Inspect source', items: [{ agentId: 'explore_1', tone: 'ongoing' }] });
  tool.state = { type: 'assembled', arguments: '{' };
  expect(subagentToolDetails(tool)).toEqual({ target: undefined, task: undefined, items: [] });
});

it.each([
  ['running', 'common:subagents.active'], ['stopping', 'common:activity.stopping'],
  ['completed', 'common:state.succeeded'], ['cancelled', 'common:state.cancelled'],
  ['timed_out', 'common:state.timed_out'], ['failed', 'common:state.failed'],
  ['limit_exceeded', 'tools:wait.limit-exceeded'], ['unknown', 'common:state.uncertain'],
])('displays %s independently of transport success', (status, label) => {
  expect(subagentToolDetails(call('agent__answer', {}, { ...activation, status })).items[0]?.status).toBe(label);
});
it('expanded list keeps human details and delegates Inspect to the native occurrence owner', async () => {
  const tool = call('agent__list', {}, { agents: [{ ...activation, description: 'Research' }] });
  const inspect = vi.fn(async () => {});
  const ui = render(<ToolInspectionContext value={inspect}><Tool tool={tool}/></ToolInspectionContext>);
  fireEvent.click(ui.getByRole('button', { name: /Agents/ }));
  expect(ui.getByText('Research')).toBeTruthy();
  expect(ui.getByText('Running')).toBeTruthy();
  fireEvent.click(ui.getByRole('button', { name: 'Inspect' }));
  expect(inspect).toHaveBeenCalledExactlyOnceWith({ occurrence: { locator: { type: 'by_message_id' as const, message_id: 'message' }, block_index: 0 }, call_id: 'call', tool_id: 'tool-agent__list' });
  await waitFor(() => expect(ui.getByRole('button', { name: 'Inspect' }).getAttribute('aria-busy')).toBe('false'));
  expect(ui.container.querySelector('pre')).toBeNull();
});
it('a standalone result without native navigation authority does not offer a misleading Inspect action', () => {
  const ui = render(<DomainActivity tool={call('agent__list', {}, { agents: [] })}/>);
  fireEvent.click(ui.getByRole('button', { name: /Agents/ }));
  expect(ui.queryByRole('button', { name: 'Inspect' })).toBeNull();
  expect(ui.queryByRole('button', { name: 'View' })).toBeNull();
});
it('empty list is shown explicitly', () => {
  const ui = render(<DomainActivity tool={call('agent__list', {}, { agents: [] })}/>);
  fireEvent.click(ui.getByRole('button', { name: /Agents/ }));
  expect(ui.getByText('No subagents')).toBeTruthy();
});

it('child delivery metadata remains readable when no child preview authority exists', async () => {
  const { PresentedFileCard } = await import('../src/presentation/attachments/PresentedFileCard');
  const ui = render(<PresentedFileCard file={{ key: 'child-report', name: 'report.md', path: '/child/report.md' }} actions={null}/>);
  expect(ui.getByText('report.md')).toBeTruthy();
  expect((ui.getByRole('button', { name: /report.md/ }) as HTMLButtonElement).disabled).toBe(true);
});
it('distinguishes a detached wait from a stopped child', () => {
  const details = (reason: string, status: string) => subagentToolDetails(call('agent__spawn', { wait: true }, { ...activation, reason, status })).items[0];
  expect(details('wait_expired', 'running')?.reason).toBe('tools:wait.still-running');
  expect(details('wait_expired', 'stopping')?.reason).toBe('tools:wait.timed_out');
  expect(details('user_input', 'running')?.reason).toBe('tools:wait.user_input');
});

it('says the Job continues after the wait expires', () => {
  const ui = render(<DomainActivity tool={call('job_output', { job_id: 'job-1', wait: true, timeout_seconds: 0.5 }, { job: { id: "job-1", kind: "bash", status: 'running' }, timed_out: true })}/>);
  fireEvent.click(ui.getByRole('button', { name: /Job status/i }));
  expect(ui.container.textContent).toMatch(/Job continues/i);
});

it('shows recorded list summaries and the number still running', () => {
  const details = subagentToolDetails(call('agent__list', {}, { agents: [
    { ...activation, status: 'failed', summary: 'Build failed' },
    { ...activation, agent_id: 'explore_2', activation_id: 'a2' },
  ] }));
  expect(details).toMatchObject({ count: 2, running: 1, items: [
    { status: 'common:state.failed', text: 'Build failed', tone: 'error' }, { status: 'common:subagents.active' },
  ] });
});

it.each(['spawn', 'send', 'answer', 'stop', 'list'])('agent__%s projects the exact recorded identity independently of script output', operation => {
  const row = { ...activation, status: 'failed', report: 'Partial report', background_job_ids: ['job-12'], runtime_archive: 'Archive locator', truncated: true };
  const receipt = subagentToolDetails(call('agent__' + operation, {}, operation === 'list' ? { agents: [row] } : row));
  expect(receipt.items).toMatchObject([{
    activation: { instance: 'agent-worker', conversation: 'child-conversation', nativeId: 'activation-a', task: 'explore_1', publicId: 'a1' },
    status: 'common:state.failed', text: 'Partial report', jobs: ['job-12'], archive: 'Archive locator', truncated: true,
  }]);
});

it('a Code Mode call opens its original report after a successor starts and rejects a mismatched answer', async () => {
  const { SubagentContext } = await import('../src/app/agent/subagent-context');
  const { Server } = await import('./fixture');
  const server = new Server();
  try {
    await server.attached('A');
    const open = vi.fn();
    let wrong = false;
    server.handlers.set('agent/answer', request => {
      expect(request.params).toMatchObject({ agent_id: 'agent-worker', activation_id: 'activation-a' });
      return { type: 'agent_answer', receipt: { ...activation, status: 'completed', report: wrong ? 'Later answer' : 'Original report',
        native_activation_id: wrong ? 'activation-b' : 'activation-a' } };
    });
    const tool = call('codemode', { code: 'return 42' }, 42);
    tool.committed_result = { status: { type: 'success' }, duration_ms: '1', content: [
      { type: 'json', value: { native_receipts: { '1': { tool_id: 'tool-agent__spawn', result: activation } }, omitted: false } },
      { type: 'text', text: 'Script completed. Output: 42' },
    ] };
    tool.code_mode = { total: 1, children: [{ sequence: 1, tool_id: 'tool-agent__spawn', name: 'agent__spawn',
      arguments: '{"task":"Locate the loader."}', state: { type: 'settled', status: { type: 'success' } },
      result: { status: { type: 'success' }, duration_ms: '1', content: [{ type: 'json', value: activation }] } }] };
    const child = { agent_id: 'agent-worker', child_conversation_id: 'child-conversation', activation_id: 'activation-b' };
    const ui = render(<SubagentContext value={{ client: server.client, sessionId: 'A', open, agents: [child as import('../../protocol/app-server/v108').RuntimeClientAgent],
      metrics: {}, metricErrors: {}, opened: [], close: vi.fn() }}><Tool tool={tool}/></SubagentContext>);
    fireEvent.click(ui.getByRole('button', { name: /Code Mode/ }));
    fireEvent.click(ui.getByRole('button', { name: /Create Agent/ }));
    fireEvent.click(ui.getByRole('button', { name: 'Source code' }));
    expect(ui.container.textContent).toContain('Output: 42');
    expect(ui.container.textContent).not.toContain('native_receipts');
    expect(ui.queryByRole('button', { name: 'explore_1' })).toBeNull();
    const link = ui.getByRole('button', { name: 'View report for explore_1 · a1' });
    fireEvent.click(link);
    expect(await ui.findByText('Original report')).toBeTruthy();
    fireEvent.click(ui.getByRole('button', { name: 'Close' }));
    wrong = true;
    fireEvent.click(link);
    expect(await ui.findByText(/This report is unavailable/)).toBeTruthy();
    expect(ui.queryByText('Later answer')).toBeNull();
    expect(open).not.toHaveBeenCalled();
  } finally { server.client.disconnect(); }
});

it.each([
  ['stopped', 'Stopped'],
  ['cancellation_requested', 'Cancellation requested'],
  ['pending_settlement', 'Waiting for termination'],
])('agent__stop distinguishes %s and remaining jobs', (outcome, label) => {
  const ui = render(<DomainActivity tool={call('agent__stop', {}, {
    ...activation, outcome, status: outcome === 'stopped' ? 'cancelled' : 'stopping', background_job_ids: ['job-12'],
  })}/>);
  fireEvent.click(ui.getByRole('button', { name: /Interrupt/ }));
  expect(ui.getByText(label)).toBeTruthy();
  expect(ui.getByText('job-12')).toBeTruthy();
});

it('distinguishes current unavailability from the last successful activation in a list', () => {
  const ui = render(<DomainActivity tool={call('agent__list', {}, { agents: [
    { ...activation, status: 'completed', description: 'Locate source', error: { code: 'agent_unavailable' } },
  ] })}/>);
  fireEvent.click(ui.getByRole('button', { name: /Agents/ }));
  expect(ui.getByText('Unavailable')).toBeTruthy();
  expect(ui.getByText('succeeded')).toBeTruthy();
  expect(ui.queryByRole('button', { name: activation.agent_id })).toBeNull();
});
