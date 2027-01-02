import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { RpcFailure } from '../src/client/errors';
import type { ForegroundToolExecution, MessageBlock } from '../../protocol/app-server/v109';
import { JournalSourceProvider } from '../src/app/agent/ObservationSource';
import { Tool } from '../src/app/agent/Tool';
import { InboundMessage } from '../src/app/agent/InboundMessage';
import { backgroundNotice } from '../src/bindings/jobs';
import { toolCard } from '../src/bindings/tools';
import { BackgroundJobs, BackgroundJobsSection } from '../src/app/agent/BackgroundJobs';
import { traceRecord } from './trace-fixture';
import { SubagentContext } from '../src/app/agent/subagent-context';
import { incrementalAgent } from './incremental-agent-fixture';
import { Server, snapshot } from './fixture';

afterEach(() => { cleanup(); vi.useRealTimers(); });
const receipt = { job_id: 'job-one', status: 'starting', background_reason: 'requested', full_output_path: '/workspace/output.txt', note: 'Native execution continuation instructions' };
function tool(value: unknown = receipt, name = 'bash', id = 'tool-bash'): ForegroundToolExecution {
  return { committed_result_deferred: false, occurrence: { locator: { type: 'by_message_id', message_id: 'assistant' }, block_index: 0 }, assembly_complete: true, message_id: 'assistant', block_index: 0, call_id: 'call-one', name, tool_id: id,
    state: { type: 'settled', arguments: '{"command":"sleep 5","run_in_background":true}', result: { status: { type: 'success' }, duration_ms: '0', content: [{ type: 'json', value: value as never }] } } };
}

it('renders a successful background launch with its recorded Job identity, without process-exit facts', () => {
  const launch = tool();
  expect(toolCard(launch)).toMatchObject({ background: true, jobId: 'job-one', state: 'success' });
  const ui = render(<Tool tool={launch}/>);
  expect(ui.getByLabelText('Tool status').textContent).toBe('Background task started');
  fireEvent.click(ui.getByRole('button', { expanded: false }));
  expect(ui.container.querySelector('[data-terminal][data-background]')).toBeTruthy();
  expect(ui.container.querySelector('[data-terminal] [data-state]')).toBeNull();
  expect(ui.queryByText('No output')).toBeNull();
  expect(ui.container.textContent).toContain('sleep 5');
  expect(ui.container.textContent).not.toContain(receipt.note);
  expect(ui.getByRole('button', { name: 'Copy' })).toBeTruthy();
  expect(ui.container.textContent).not.toContain('Job · job-one');
  fireEvent.click(ui.getByRole('button', { name: 'Job job-one', expanded: false }));
  expect(ui.container.textContent).toContain('Job · job-one');
});

it('keeps ordered, progressively disclosed Bash Job controls after a script fails', async () => {
  const server = new Server();
  try {
    const live = { handle: receipt.job_id, job_id: 'native', tool_name: 'bash', state: 'running' as const, bash: { command: 'sleep 5' } };
    server.snapshots.set('A', { ...snapshot(), jobs: [live] });
    await server.attached('A');
    const job = { id: receipt.job_id, owner_agent_id: 'root', kind: 'bash', label: 'sleep 5', started_at: null };
    server.handlers.set('job/output', () => ({ type: 'job_output', result: {
      job: { ...job, status: 'running' }, output: 'still working', truncated: false, timed_out: false,
    } }));
    server.handlers.set('job/kill', () => ({ type: 'job_kill', result: { job: { ...job, status: 'cancelled' }, outcome: 'stopped' } }));
    const launch = tool();
    if (launch.state.type !== 'settled') throw Error('Expected a launch receipt');
    const script: ForegroundToolExecution = { ...launch, tool_id: 'tool-codemode', name: 'codemode',
      state: { type: 'settled', arguments: JSON.stringify({ code: 'await tools.bash({ command: "sleep 5", run_in_background: true })' }),
        result: { status: { type: 'failed', error: 'Script failed' }, duration_ms: '9', content: [{ type: 'text', text: 'Partial output' }] } },
      code_mode: { total: 21, children: [
        ...Array.from({ length: 20 }, (_, index) => ({ sequence: 21 - index, tool_id: 'tool-read', name: 'read',
          arguments: JSON.stringify({ path: 'notes.txt' }), state: { type: 'running' as const } })),
        { sequence: 1, tool_id: 'tool-bash', name: 'bash', arguments: launch.state.arguments,
          state: { type: 'settled', status: launch.state.result.status }, result: launch.state.result },
      ] },
    };
    const source = { client: server.client, target: server.target('A'), cut: () => undefined, owned: () => true };
    const ui = render(<JournalSourceProvider source={source}><Tool tool={script}/></JournalSourceProvider>);
    const order = () => Array.from(ui.container.querySelectorAll<HTMLElement>('[data-code-mode-child]'), item => Number(item.dataset.codeModeChild));
    expect(ui.container.textContent).toContain('Partial output');
    expect(order()).toEqual(Array.from({ length: 20 }, (_, i) => i + 1));
    fireEvent.click(ui.getByRole('button', { name: 'Show 1 more' }));
    expect(order().at(-1)).toBe(21);
    fireEvent.click(ui.getByRole('button', { name: /^Run command/, expanded: false }));
    fireEvent.click(ui.getByRole('button', { name: 'Job job-one', expanded: false }));
    fireEvent.click(ui.getByRole('button', { name: 'Load task details' }));
    expect(await ui.findByText('still working')).toBeTruthy();
    expect((await server.waitFor('job/output', 1)).params).toMatchObject({ target: source.target, job_id: job.id, wait: false });
    fireEvent.click(ui.getByRole('button', { name: 'Stop task job-one' }));
    expect(server.requests.some(row => row.request.method === 'job/kill')).toBe(false);
    fireEvent.click(ui.getByRole('button', { name: 'Confirm stop' }));
    expect(await ui.findByText('Job stopped')).toBeTruthy();
    expect((await server.waitFor('job/kill', 1)).params).toMatchObject({ target: source.target, job_id: job.id });
    expect(ui.queryByRole('button', { name: 'Stop task job-one' })).toBeNull();
    await act(async () => { fireEvent.click(ui.getByRole('button', { name: 'Refresh observation' })); });
    expect(server.requests.filter(row => row.request.method === 'job/output')).toHaveLength(2);
    expect(ui.getByText('Job stopped')).toBeTruthy();
    expect(ui.queryByRole('button', { name: 'Stop task job-one' })).toBeNull();
    server.handlers.set('job/output', () => {
      throw new RpcFailure({ code: -32000, message: 'Output unavailable', data: { kind: 'read_cut_expired' } });
    });
    fireEvent.click(ui.getByRole('button', { name: 'Refresh observation' }));
    expect((await ui.findByRole('alert')).textContent).toContain('Output unavailable');
    expect(server.requests.filter(row => row.request.method === 'job/output')).toHaveLength(3);
    expect(ui.getByText('Job stopped')).toBeTruthy();
    await act(async () => server.update('A', { ...snapshot(), jobs: [live] }));
    render(<BackgroundJobs client={server.client} sessionId="A"/>);
    expect(document.querySelector('[data-job-id="native"]')?.getAttribute('data-job-state')).toBe('cancelled');
    expect(screen.queryByRole('button', { name: 'Stop task sleep 5' })).toBeNull();
    expect(ui.getByText('still working')).toBeTruthy();
  } finally { server.client.disconnect(); }
});

it('shows output at promotion without claiming that Bash exited', () => {
  const launch = tool({ ...receipt, status: 'running', background_reason: 'foreground_timeout', output: 'first line\nsecond line\n', truncated: true });
  launch.state.arguments = '{"command":"sleep 5"}';
  const ui = render(<Tool tool={launch}/>);
  expect(ui.getByLabelText('Tool status').textContent).toBe('Moved to background');
  fireEvent.click(ui.getByRole('button', { expanded: false }));
  const terminal = ui.container.querySelector('[data-terminal][data-background][data-body]');
  expect(terminal).toBeTruthy();
  expect(terminal?.textContent).toContain('first line');
  expect(terminal?.textContent).toContain('second line');
  expect(terminal?.querySelector('[data-state]')).toBeNull();
  fireEvent.click(ui.getByRole('button', { name: 'Job job-one', expanded: false }));
  expect(ui.getByText('/workspace/output.txt', { exact: true })).toBeTruthy();
  expect(ui.getByText('Earlier output was truncated.')).toBeTruthy();
  expect(ui.queryByText(receipt.note)).toBeNull();
});

it('agent messages disclose their recorded content without a separate View agent button', () => {
  const agent = incrementalAgent(), open = vi.fn(), server = new Server();
  const ui = render(<SubagentContext.Provider value={{ client: server.client, agents: [agent], metrics: {}, metricErrors: {}, opened: [], open, close: () => {} }}>
    <InboundMessage message={{ role: 'user', id: 'agent-message', source: { agent: { agent_id: agent.agent_id } }, content: [{ type: 'text', text: 'Original agent result' }] }}/>
  </SubagentContext.Provider>);
  fireEvent.click(ui.getByRole('button', { expanded: false }));
  expect(ui.getByText('Original agent result', { selector: 'p' })).toBeTruthy();
  expect(ui.queryByRole('button', { name: 'View agent' })).toBeNull();
  expect(ui.getAllByRole('button')).toHaveLength(1);
  expect(open).not.toHaveBeenCalled();
});

it('keeps a refused or failed launch on the ordinary diagnostic path', () => {
  const failed = tool();
  failed.state = { type: 'settled', arguments: failed.state.arguments, result: { status: { type: 'denied', reason: 'Permission refused' }, duration_ms: '0' } };
  expect(toolCard(failed).background).toBe(false);
  const ui = render(<Tool tool={failed}/>);
  fireEvent.click(ui.getByRole('button', { expanded: false }));
  expect(ui.container.textContent).toContain('Permission refused');
  expect(ui.container.querySelector('[data-background]')).toBeNull();
});

it('shows recorded Job failure independently of a successful job_output Tool receipt', () => {
  const ui = render(<Tool tool={tool({ job: { id: 'job-one', kind: 'bash', status: 'failed' }, output: 'Command failed' }, 'job_output', 'tool-job_output')}/>);
  expect(ui.container.textContent).toContain('failed');
  fireEvent.click(ui.getByRole('button', { expanded: false }));
  expect(ui.getByText('Command failed')).toBeTruthy();
  expect(ui.container.querySelectorAll('[data-tool-details]')).toHaveLength(1);
  expect(ui.queryByText('Full task record')).toBeNull();
  expect(ui.queryByText('Recorded task result')).toBeNull();
  expect(ui.getByRole('button', { name: 'Copy' })).toBeTruthy();
  expect(ui.queryByRole('button', { name: 'Cancel Job' })).toBeNull();
});

it('recognizes only exact runtime terminal notices and preserves terminal output', () => {
  const message: Extract<MessageBlock, { role: 'user' }> = { role: 'user', id: 'background-exec_01900000-0000-7000-8000-000000000001-terminal', source: 'runtime', kind: 'message', content: [{ type: 'text', text: 'Job 1000 (bash) settled: outcome_unknown\n\nResult:\nExternal outcome was not proven' }] };
  const ui = render(<InboundMessage message={message}/>);
  expect(ui.container.querySelector('[data-inbound-source="job"]')).toBeTruthy();
  fireEvent.click(ui.getByRole('button', { expanded: false }));
  expect(ui.getByText('External outcome was not proven')).toBeTruthy();
  expect(ui.container.textContent).not.toContain('Job 1000 (bash) settled:');
  expect(backgroundNotice({ ...message, source: 'human' })).toBeUndefined();
  expect(backgroundNotice({ ...message, id: 'ordinary-context' })).toBeUndefined();
  expect(backgroundNotice({ ...message, content: [{ type: 'text', text: 'Job 1000 (bash) settled: publishing_terminal' }] })).toBeUndefined();
});

it('uses a matching native Trace start for the open-menu clock and switches to relative time at completion', async () => {
  vi.useFakeTimers(); vi.setSystemTime(new Date('2026-10-19T12:00:05Z'));
  const job = { handle: '1000', job_id: 'job-one', tool_name: 'bash', state: 'running' as const };
  const records = [traceRecord(1, { kind: 'background', native_id: job.job_id, timing: { started_at: '2026-10-19T12:00:00Z' } })];
  const ui = render(<BackgroundJobsSection jobs={[job]} records={records}/>);
  expect(screen.getByText('5s')).toBeTruthy();
  await act(async () => vi.advanceTimersByTime(2000));
  expect(screen.getByText('7s')).toBeTruthy();
  ui.rerender(<BackgroundJobsSection jobs={[{ ...job, state: 'succeeded', result: { status: { type: 'success' }, duration_ms: '6000' } }]} records={[traceRecord(1, { kind: 'background', native_id: job.job_id, timing: { started_at: '2026-10-19T12:00:00Z', ended_at: '2026-10-19T12:00:06Z' } })]}/>);
  await act(async () => vi.advanceTimersByTime(3000));
  expect(screen.getByText('now')).toBeTruthy();
  await act(async () => vi.advanceTimersByTime(60000));
  expect(screen.getByText('1min ago')).toBeTruthy();
});

it('keeps a Bash command, exit details and short output together in the turn notification', () => {
  const text = 'Job 1000 (bash) settled: succeeded\n\nResult:\nCommand: sleep 3 && echo $RANDOM\nexit code: 0, duration: 3.012s\nOutput:\n3074\n';
  const message: Extract<MessageBlock, { role: 'user' }> = {
    role: 'user', id: 'background-exec_01900000-0000-7000-8000-000000000001-terminal',
    source: 'runtime', kind: 'message', content: [{ type: 'text', text }],
  };
  const ui = render(<InboundMessage message={message} inbound={{ trigger: 'continuation', followup: true }}/>);
  fireEvent.click(ui.getByRole('button', { name: 'Background task status update', expanded: false }));
  expect(ui.container.querySelector('[data-turn-trigger]')?.textContent).toContain(text);
});

it.each([
  ['information', false, 'inject'],
  ['continuation', false, 'inject'],
  ['continuation', true, 'queue'],
  ['actionable', false, 'steer'],
  ['actionable', true, 'queue'],
] as const)('renders %s with followup=%s as %s using the adopted receipt', (trigger, followup, delivery) => {
  const text = 'Job 1000 (bash) settled: failed\n\nResult:\nCommand: exit 1\nexit code: 1';
  const message: Extract<MessageBlock, { role: 'user' }> = {
    role: 'user', id: 'background-exec_01900000-0000-7000-8000-000000000001-terminal',
    source: 'runtime', kind: 'message', content: [{ type: 'text', text }],
  };
  const ui = render(<InboundMessage message={message} inbound={{ trigger, followup }}/>);
  const toggle = ui.getByRole('button', { expanded: false });
  expect(toggle.closest('[data-inbound-delivery]')?.getAttribute('data-inbound-delivery')).toBe(delivery);
  if (followup) expect(toggle.textContent).toContain('Background task status update');
  else {
    expect(toggle.textContent).toContain('Context injection');
    expect(toggle.textContent).toContain('tool-jobs');
    expect(toggle.textContent).toContain('bash · failed · exit 1');
  }
  expect(toggle.textContent).not.toContain('Steered');
  fireEvent.click(toggle);
  expect(ui.container.textContent).toContain(text);
  expect(!!ui.container.querySelector('[data-turn-trigger]')).toBe(followup);
});
