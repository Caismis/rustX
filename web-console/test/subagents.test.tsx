import { agentDuration } from '../src/app/agent/subagent-state';
import { agentMetrics } from './agent-statistics-fixture';
import { act, cleanup, fireEvent, render, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { panelFolds, usePanelActivities, SubagentsSection } from '../src/app/agent/SessionPanelSubagents';
import { AgentConversationContext, SubagentContext } from '../src/app/agent/subagent-context';
import { Tool } from '../src/app/agent/Tool';
import { nativeTool } from './native-tool-cases';
import { Message } from '../src/app/agent/Message';
import { JournalSourceProvider } from '../src/app/agent/ObservationSource';
import { AgentTranscript } from '../src/app/agent/AgentTranscript';
import { RuntimeFacts } from './runtime-facts';
import { SubagentAside, SubagentScope, SubagentHeader, SubagentSurface } from '../src/app/agent/Subagents';
import { cellKind } from '../src/app/trajectory/TrajectoryCell';
import { Server, snapshot, checkpoint, domainReceipt, childConversation } from './fixture';
import type { RuntimeClientAgent, MessageBlock } from '../../protocol/app-server/v108';
const servers: Server[] = [];
afterEach(() => { cleanup(); for (const server of servers.splice(0)) server.client.disconnect(); });
const agent: RuntimeClientAgent = { title: 'Research', agent_id: 'child', agent: 'Research', parent_agent_id: 'root', child_conversation_id: 'child-conversation', activation_id: 'activation', state: 'inactive', activation_state: 'succeeded', definition_digest: 'd', profile_digest: 'p', started_at: '2026-10-08T00:00:00Z', observation: { attempt_id: null, revision: '1', activity: { type: 'awaiting_activity' }, counters: { model_requests: 1, model_retries: 0, tool_executions: 0 } }, workspace: '/workspace' };
const report: MessageBlock = { role: 'user', id: 'return', source: { agent: { agent_id: 'child' } }, content: [{ type: 'text', text: '**Research result**' }] };
it('labels runtime archive instructions separately from the child report', () => {
  const ui = render(<Message message={{ ...report, content: [...report.content, { type: 'runtime_archive', text: 'Read the archive' }] }}/>);
  const toggle = ui.getByRole('button', { name: /Message from/ });
  expect(toggle.textContent).not.toContain('Read the archive');
  fireEvent.click(toggle);
  expect(ui.getByText('Runtime archive instructions').parentElement?.textContent).toContain('Read the archive');
  expect(ui.container.querySelector('strong')?.textContent).toBe('Research result');
});

it('agent return is a context disclosure, while a human message remains a user bubble', () => {
  const s = snapshot(); s.transcript = { entries: [{ cursor: '1', item: { type: 'message', message: report } }] };
  const ui = render(<AgentTranscript snapshot={s}/>);
  expect(ui.container.querySelector('[data-inbound-source="agent"]')).toBeTruthy();
  expect(ui.container.querySelector('[data-user-message]')).toBeNull();
  expect(ui.queryByLabelText('Message actions')).toBeNull();
  fireEvent.click(ui.getByRole('button', { name: /Message from/ }));
  expect(ui.container.querySelector('strong')?.textContent).toBe('Research result');
  ui.rerender(<Message message={{ ...report, source: 'human' }}/>);
  expect(ui.container.querySelector('[data-inbound-source]')).toBeNull();
});
it('agents move out of the message footer and open through the header without losing parent draft', async () => {
  const server = new Server(); servers.push(server); await server.attached('A');
  server.handlers.set('agent/statistics', () => ({ type: 'agent_statistics', metrics: agentMetrics }));
  server.snapshots.get('A')!.agents = [agent]; await server.client.refresh('A');
  const ui = render(<SubagentScope client={server.client} sessionId="A"><SubagentHeader title="Parent"/><SubagentSurface><input aria-label="Root draft" defaultValue="keep me"/><RuntimeFacts snapshot={server.snapshots.get('A')!}/></SubagentSurface></SubagentScope>);
  expect(ui.queryByLabelText('Agent Research')).toBeNull();
  fireEvent.click(ui.getByRole('button', { name: 'Subagents' }));
  await act(async () => { fireEvent.click(ui.getByRole('treeitem', { name: /Research/ })); });
  expect(ui.getByLabelText('Agent Research')).toBeTruthy();
  expect(await ui.findByRole('button', { name: /12K tok/ })).toBeTruthy();
  expect(ui.container.querySelector('[data-composer-dock]')).toBeTruthy();
  expect(ui.getByText('10%')).toBeTruthy();
  expect(ui.queryByRole('textbox', { name: 'Root draft' })).toBeNull();
  fireEvent.click(ui.getByRole('button', { name: 'Parent' }));
  expect((ui.getByRole('textbox', { name: 'Root draft' }) as HTMLInputElement).value).toBe('keep me');
});
function showDispatch(server: Server, once = false) {
  const activation = { agent_id: 'explore_1', activation_id: 'a1', instance_id: agent.agent_id,
    child_conversation_id: agent.child_conversation_id, native_activation_id: agent.activation_id,
    profile: 'explore', once, status: once ? 'running' : 'completed', ...(once ? { reason: 'user_input' } : {}) };
  const tool = nativeTool('tool-codemode', 'codemode', { code: 'return 42' }, [{ type: 'text', text: '42' }]);
  tool.code_mode = { total: 1, children: [{ sequence: 1, tool_id: 'tool-agent__spawn', name: 'agent__spawn',
    arguments: JSON.stringify({ task: 'Research', profile: 'explore', once }), state: { type: 'settled', status: { type: 'success' } },
    result: { status: { type: 'success' }, duration_ms: '1', content: [{ type: 'json', value: activation }] } }] };
  const ui = render(<SubagentScope client={server.client} sessionId="A"><SubagentHeader title="Parent"/>
    <SubagentSurface><Tool tool={tool}/></SubagentSurface></SubagentScope>);
  fireEvent.click(ui.getByRole('button', { name: /Code Mode/ }));
  fireEvent.click(ui.getByRole('button', { name: /Create Agent/ }));
  fireEvent.click(ui.getByRole('button', { name: activation.agent_id }));
  return ui;
}

it.each([false, true])('opens a receipt outside the first 32 agents only for the recorded activation (successor: %s)', async successor => {
  const server = new Server(); servers.push(server);
  const head = server.snapshots.get('A')!;
  head.agents = Array.from({ length: 32 }, (_, index) => ({ ...agent, agent_id: `worker-${index}`, title: `Worker ${index}` }));
  const cut = checkpoint(head);
  cut.read_cut.collection_cuts.agents = { generation: '1', total: 33 };
  cut.collections.push({ domain: 'agents', revision: '1', loaded: '32', total: '33', next_offset: '32' });
  server.handlers.set('session/checkpoint', () => ({ type: 'checkpoint', checkpoint: cut }));
  server.handlers.set('agent/status', () => domainReceipt('agents.child', [successor ? { ...agent, activation_id: 'successor' } : agent]));
  server.handlers.set('agent/statistics', () => ({ type: 'agent_statistics', metrics: agentMetrics }));
  server.handlers.set('agent/observe', () => childConversation({ entries: [] }, agent.agent_id, agent.activation_id, agent.child_conversation_id));
  await server.attached('A');
  const ui = showDispatch(server);
  if (successor) {
    expect(await ui.findByRole('alert')).toBeTruthy();
    expect(ui.queryByLabelText('Agent Research')).toBeNull();
    expect(ui.getByRole('button', { name: 'View report for explore_1 · a1' })).toBeTruthy();
  } else {
    expect(await ui.findByLabelText('Agent Research')).toBeTruthy();
  }
  expect(server.requests.find(row => row.request.method === 'agent/status')?.request.params).toMatchObject({ agent_id: agent.agent_id });
  expect(server.requests.some(row => row.request.method === 'conversation/checkpointPage')).toBe(false);
});

it.each(['receipt', 'native'])('allows Stop but no steering on a detached one-shot from the %s', async source => {
  const server = new Server(); servers.push(server);
  server.snapshots.get('A')!.agents = [{ ...agent, state: 'active', activation_state: 'running', current_activation: agent.activation_id, once: source === 'native' }];
  server.handlers.set('agent/statistics', () => ({ type: 'agent_statistics', metrics: agentMetrics }));
  server.handlers.set('agent/observe', () => childConversation({ entries: [] }, agent.agent_id, agent.activation_id, agent.child_conversation_id));
  server.handlers.set('agent/interrupt', () => ({ type: 'agent_interruption_accepted', agent_id: agent.agent_id, activation_id: agent.activation_id }));
  await server.attached('A');
  const ui = showDispatch(server, source === 'receipt');
  expect(await ui.findByLabelText('Agent Research')).toBeTruthy();
  expect(ui.queryByRole('textbox', { name: 'Message Agent Research' })).toBeNull();
  expect(ui.queryByRole('button', { name: /^(Send|Steer)$/ })).toBeNull();
  await act(async () => { fireEvent.click(ui.getByRole('button', { name: 'Stop' })); await server.waitFor('agent/interrupt', 1); });
  expect(server.requests.some(row => row.request.method === 'agent/sendMessage')).toBe(false);
});

it('opens an unseen terminal agent beyond the active window and rediscovers it after reconnect', async () => {
  const server = new Server(); servers.push(server);
  const head = server.snapshots.get('A')!;
  head.agents = Array.from({ length: 32 }, (_, index) => ({ ...agent, agent_id: `worker-${index}`, title: `Worker ${index}`, state: 'active', activation_state: 'running' }));
  const cut = checkpoint(head);
  cut.read_cut.collection_cuts.agents = { generation: '1', total: 33 };
  cut.collections.push({ domain: 'agents', revision: '1', loaded: '32', total: '33', next_offset: '32' });
  server.handlers.set('session/checkpoint', () => ({ type: 'checkpoint', checkpoint: cut }));
  const page = domainReceipt('agents', [agent], { total: 33 }).page;
  page.read_cut = cut.read_cut;
  page.items[0]!.identity = agent.agent_id;
  page.items[0]!.offset = '32';
  server.handlers.set('conversation/checkpointPage', request => {
    if (request.method !== 'conversation/checkpointPage' || request.params.domain !== 'agents' || request.params.offset !== 32) throw Error('Unexpected continuation');
    return { type: 'checkpoint_page', page };
  });
  server.handlers.set('agent/status', () => domainReceipt('agents.child', [agent]));
  server.handlers.set('agent/statistics', () => ({ type: 'agent_statistics', metrics: agentMetrics }));
  server.handlers.set('agent/observe', () => childConversation({ entries: [] }, agent.agent_id, agent.activation_id, agent.child_conversation_id));
  await server.attached('A');
  const ui = render(<SubagentScope client={server.client} sessionId="A"><SubagentHeader title="Parent"/><SubagentSurface>Parent chat</SubagentSurface></SubagentScope>);
  for (const reconnect of [false, true]) {
    if (reconnect) await act(async () => { server.client.disconnect(); await server.attached('A'); });
    fireEvent.click(await ui.findByRole('button', { name: 'Subagents' }));
    expect(ui.queryByText('Research')).toBeNull();
    expect(ui.getByText('1–32 of 33 subagents')).toBeTruthy();
    fireEvent.click(ui.getByRole('button', { name: 'Read next page' }));
    await ui.findByRole('treeitem', { name: /Research/ });
    expect(ui.queryByRole('treeitem', { name: /Worker 0/ })).toBeNull();
    expect(ui.getByText('33–33 of 33 subagents')).toBeTruthy();
    expect(ui.queryByRole('button', { name: 'Read next page' })).toBeNull();
    const tree = (aside: boolean) => <SubagentScope client={server.client} sessionId="A"><SubagentHeader title="Parent"/><SubagentSurface>Parent chat</SubagentSurface>{aside && <SubagentAside id={agent.agent_id} visible/>}</SubagentScope>;
    ui.rerender(tree(true));
    expect(await ui.findByLabelText('Agent Research')).toBeTruthy();
    fireEvent.click(ui.getByRole('button', { name: 'Previous page' }));
    expect(ui.getByText('Worker 0')).toBeTruthy();
    expect(ui.getByLabelText('Agent Research')).toBeTruthy();
    ui.rerender(tree(false));
    fireEvent.click(ui.getByRole('button', { name: 'Read next page' }));
    fireEvent.click(await ui.findByRole('treeitem', { name: /Research/ }));
    expect(await ui.findByLabelText('Agent Research')).toBeTruthy();
  }
}, 25000);

it('trajectory classifies native agent inbound records as context', () => {
  expect(cellKind({ type: 'RecordRow', record: { kind: 'context', agent_id: 'child' } } as Parameters<typeof cellKind>[0])).toBe('context');
});

it('native active clocks freeze when inactive and exclude idle time', () => {
  const metrics = { ...agentMetrics, duration: { settled_ms: '15000', active: { started_at: '2026-10-08T00:00:00Z', observed_at: '2026-10-08T00:00:02Z', running: false } } };
  expect(agentDuration(metrics, Date.parse('2026-10-08T00:10:00Z'))).toBe(17000);
  metrics.duration.active.running = true;
  expect(agentDuration(metrics, Date.parse('2026-10-08T00:00:05Z'))).toBe(20000);
});

it('large child lists bound background meter requests without blocking the parent', async () => {
  const server = new Server(); servers.push(server); await server.attached('A');
  server.snapshots.get('A')!.agents = Array.from({ length: 80 }, (_, index) => ({ ...agent, agent_id: `child-${index}` }));
  await server.client.refresh('A');
  server.held.add('agent/statistics');
  const { useSubagents } = await import('../src/app/agent/subagent-context');
  function PickLast() { const scope = useSubagents()!; return <button onClick={() => scope.open('child-79')}>Pick last child</button>; }
  const ui = render(<SubagentScope client={server.client} sessionId="A"><input aria-label="Parent input"/><PickLast/></SubagentScope>);
  const reads = () => server.requests.filter(row => row.request.method === 'agent/statistics');
  await waitFor(() => expect(reads()).toHaveLength(2));
  fireEvent.change(ui.getByRole('textbox'), { target: { value: 'Still usable' } });
  expect((ui.getByRole('textbox') as HTMLInputElement).value).toBe('Still usable');
  fireEvent.click(ui.getByText('Pick last child'));
  expect(reads()).toHaveLength(2);
  await act(async () => {
    server.held.delete('agent/statistics');
    for (const row of reads()) server.reply(row.request);
  });
  await waitFor(() => expect(reads()).toHaveLength(80));
  expect((reads()[2].request.params as { agent_id: string }).agent_id).toBe('child-79');
  expect(new Set(reads().map(row => (row.request.params as { agent_id: string }).agent_id)).size).toBe(80);
  await waitFor(() => expect(server.client.agentMeters.getSnapshot().readings.size).toBe(80));
});

it('an obsolete attachment cannot publish late meters or overwrite its successor', async () => {
  const { useSubagents } = await import('../src/app/agent/subagent-context');
  const server = new Server(); servers.push(server); server.snapshots.get('A')!.agents = [agent];
  await server.attached('A'); server.held.add('agent/statistics');
  function Meter() { return <output>{useSubagents()?.metrics.child?.duration.settled_ms ?? 'unknown'}</output>; }
  const ui = render(<SubagentScope client={server.client} sessionId="A"><Meter/></SubagentScope>);
  const old = await server.waitFor('agent/statistics', 1);
  await act(async () => { await server.client.release('A'); await server.client.attach('A'); });
  const current = await server.waitFor('agent/statistics', 2);
  await act(async () => server.socket.success(current, { type: 'agent_statistics', metrics: { ...agentMetrics, duration: { settled_ms: '999', active: null } } }));
  expect(ui.getByText('999')).toBeTruthy();
  await act(async () => server.reply(old));
  expect(ui.getByText('999')).toBeTruthy();
  ui.rerender(<SubagentScope client={server.client} sessionId="A"><Meter/></SubagentScope>);
  expect(server.requests.filter(row => row.request.method === 'agent/statistics')).toHaveLength(2);
});

it('two stalled A reads do not block B; repeated scope switches retain a four-request bound and late A cannot publish', async () => {
  const server = new Server(); servers.push(server); await server.attached('A', 'B');
  server.handlers.set('agent/statistics', () => ({ type: 'agent_statistics', metrics: agentMetrics }));
  for (const id of ['A', 'B']) { server.snapshots.get(id)!.agents = Array.from({ length: 5 }, (_, i) => ({ ...agent, agent_id: `child-${i}` })); await server.client.refresh(id); }
  server.held.add('agent/statistics');
  const { useSubagents } = await import('../src/app/agent/subagent-context');
  function Readings() { return <output>{Object.keys(useSubagents()!.metrics).join(',') || 'unknown'}</output>; }
  const view = (id: string) => <SubagentScope client={server.client} sessionId={id}><Readings/></SubagentScope>;
  const ui = render(view('A')); await server.waitFor('agent/statistics', 2);
  ui.rerender(view('B')); await server.waitFor('agent/statistics', 4);
  const reads = () => server.requests.filter(row => row.request.method === 'agent/statistics');
  expect(reads().map(row => (row.request.params as { target: { session_id: string } }).target.session_id)).toEqual(['A', 'A', 'B', 'B']);
  for (let i = 0; i < 20; i++) { ui.rerender(view('A')); ui.rerender(view('B')); }
  expect(reads()).toHaveLength(4);
  await act(async () => { server.reply(reads()[0].request); await server.waitFor('agent/statistics', 5); });
  expect(ui.getByText('unknown')).toBeTruthy();
  expect((reads()[4].request.params as { target: { session_id: string } }).target.session_id).toBe('B');
  await act(async () => { server.reply(reads()[4].request); });
  await ui.findByText('child-0');
});

it('connection replacement invalidates observations without releasing unacknowledged native work', async () => {
  const server = new Server(); servers.push(server);
  server.snapshots.get('A')!.agents = [agent, { ...agent, agent_id: 'second' }];
  await server.attached('A'); server.held.add('agent/statistics');
  const ui = render(<SubagentScope client={server.client} sessionId="A"><SubagentHeader title="Parent"/></SubagentScope>);
  await server.waitFor('agent/statistics', 2);
  await act(async () => { await server.client.disconnect(); await server.attached('A'); });
  await server.waitFor('agent/statistics', 4);
  await act(async () => { await server.client.disconnect(); await server.attached('A'); });
  expect(server.requests.filter(row => row.request.method === 'agent/statistics')).toHaveLength(4);
  expect(server.client.agentMeters.getSnapshot().blocked).toBe(true);
  ui.unmount();
  render(<SubagentScope client={server.client} sessionId="A"><SubagentHeader title="Parent"/></SubagentScope>);
  expect(server.requests.filter(row => row.request.method === 'agent/statistics')).toHaveLength(4);
});

it('obsolete queued meter reads fail the existing transport admission proof before any RPC is sent', async () => {
  const server = new Server(); servers.push(server);
  for (const id of ['A', 'B']) server.snapshots.get(id)!.agents = [agent, { ...agent, agent_id: 'second' }];
  await server.attached('A', 'B'); server.held.add('session/statistics'); server.held.add('agent/statistics');
  const pending = Array.from({ length: 6 }, () => server.client.request({ method: 'session/statistics', params: { session_id: 'A' } }, 'session_statistics').catch(() => {}));
  const blockers = server.requests.filter(row => row.request.method === 'session/statistics').slice(-6);
  expect(blockers).toHaveLength(6);
  const view = (id: string) => <SubagentScope client={server.client} sessionId={id}><span/></SubagentScope>;
  const ui = render(view('A')); ui.rerender(view('B'));
  expect(server.requests.filter(row => row.request.method === 'agent/statistics')).toHaveLength(0);
  await act(async () => { for (const blocker of blockers) server.reply(blocker.request); await Promise.all(pending); });
  await server.waitFor('agent/statistics', 2);
  expect(server.requests.filter(row => row.request.method === 'agent/statistics').map(row => (row.request.params as { target: { session_id: string } }).target.session_id)).toEqual(['B', 'B']);
});

it('a correlated native failure frees capacity, renders an error without zero usage and is not retried by rerenders', async () => {
  const { RpcFailure } = await import('../src/client/errors');
  const { useSubagents } = await import('../src/app/agent/subagent-context');
  const server = new Server(); servers.push(server); server.snapshots.get('A')!.agents = [agent]; await server.attached('A');
  server.handlers.set('agent/statistics', () => { throw new RpcFailure({ code: -32000, message: 'durable read unavailable' }); });
  function Reading() { const scope = useSubagents()!; return <output>{scope.metrics.child ? 'metrics' : 'unknown'}:{scope.metricErrors.child}</output>; }
  const view = <SubagentScope client={server.client} sessionId="A"><Reading/></SubagentScope>;
  const ui = render(view); await ui.findByText(/unknown:durable read unavailable/);
  ui.rerender(view);
  await act(async () => { await server.client.request({ method: 'session/statistics', params: { session_id: 'A' } }, 'session_statistics'); });
  expect(server.requests.filter(row => row.request.method === 'agent/statistics')).toHaveLength(1);
  expect(server.client.agentMeters.getSnapshot().blocked).toBe(false);
});

it('Release revokes meter admission and publication before a held detach acknowledges, then Open services fresh demands', async () => {
  const { useSubagents } = await import('../src/app/agent/subagent-context');
  const server = new Server(); servers.push(server);
  server.snapshots.get('A')!.agents = [agent, { ...agent, agent_id: 'second' }, { ...agent, agent_id: 'third' }, { ...agent, agent_id: 'fourth' }];
  await server.attached('A'); server.held.add('agent/statistics'); server.held.add('session/detach');
  function Reading() { return <output>{Object.keys(useSubagents()!.metrics).length}</output>; }
  const ui = render(<SubagentScope client={server.client} sessionId="A"><Reading/></SubagentScope>);
  const reads = () => server.requests.filter(row => row.request.method === 'agent/statistics');
  await server.waitFor('agent/statistics', 2);
  let release!: Promise<void>;
  await act(async () => {
    release = server.client.release('A');
    expect(server.client.getSnapshot().views.A.attachmentIntent).toBe('released');
    expect(server.client.getSnapshot().views.A.attachment).toBe('attached');
    server.reply(reads()[0].request);
  });
  expect(reads()).toHaveLength(2); expect(ui.getByText('0')).toBeTruthy();
  await act(async () => { server.reply(reads()[1].request); });
  expect(reads()).toHaveLength(2); expect(ui.getByText('0')).toBeTruthy();
  await act(async () => { server.reply(await server.waitFor('session/detach', 1)); await release; });
  await act(async () => { server.held.delete('agent/statistics'); await server.client.attach('A'); });
  expect(reads()).toHaveLength(6); expect(ui.getByText('4')).toBeTruthy();
});

it('Release and batched Open cannot admit any replacement scope against T1 before native T2 attach', async () => {
  const { useSubagents } = await import('../src/app/agent/subagent-context');
  const server = new Server(); servers.push(server); server.snapshots.get('A')!.agents = Array.from({ length: 4 }, (_, i) => ({ ...agent, agent_id: `child-${i}` }));
  await server.attached('A'); server.held.add('agent/statistics'); server.held.add('session/detach'); server.held.add('thread/resume');
  function Reading() { return <output>{Object.keys(useSubagents()!.metrics).length}</output>; }
  const ui = render(<SubagentScope client={server.client} sessionId="A"><Reading/></SubagentScope>);
  const reads = () => server.requests.filter(row => row.request.method === 'agent/statistics');
  await server.waitFor('agent/statistics', 2);
  const old = server.client.agentMeters.getSnapshot().scope!, oldTarget = server.target('A');
  let release!: Promise<void>, reopen!: Promise<void>;
  await act(async () => { release = server.client.release('A'); reopen = server.client.attach('A'); expect(old.current()).toBe(false); });
  const replacement = server.client.agentMeters.getSnapshot().scope!;
  expect(replacement).not.toBe(old); expect(replacement.current()).toBe(false);
  expect(server.client.getSnapshot().views.A.target).toEqual(oldTarget); expect(() => server.client.target('A')).toThrow('not authoritatively attached'); expect(reads()).toHaveLength(2);
  for (const row of reads()) {
    await act(async () => { server.reply(row.request); });
    expect(reads()).toHaveLength(2); expect(ui.getByText('0')).toBeTruthy();
  }
  await act(async () => { server.reply(await server.waitFor('session/detach', 1)); await release; });
  const attaching = await server.waitFor('thread/resume', 2);
  expect(reads()).toHaveLength(2); expect(server.client.getSnapshot().views.A.attachmentObservation).toBeUndefined();
  await act(async () => { server.reply(attaching); await reopen; });
  const newTarget = server.target('A'); expect(newTarget.attachment_id).not.toBe(oldTarget.attachment_id);
  expect(reads()).toHaveLength(4);
  for (let i = 2; i < 6; i++) await act(async () => { server.reply(reads()[i].request); });
  expect(reads()).toHaveLength(6); expect(ui.getByText('4')).toBeTruthy();
  expect(reads().slice(2).every(row => (row.request.params as { target: { attachment_id: string } }).target.attachment_id === newTarget.attachment_id)).toBe(true);
});

it('late T1 results cannot overwrite admitted T2 statistics after Release and reattach', async () => {
  const { useSubagents } = await import('../src/app/agent/subagent-context');
  const server = new Server(); servers.push(server); server.snapshots.get('A')!.agents = [agent, { ...agent, agent_id: 'second' }];
  await server.attached('A'); server.held.add('agent/statistics');
  function Reading() { return <output>{Object.values(useSubagents()!.metrics).map(value => value.duration.settled_ms).join(',') || 'unknown'}</output>; }
  const ui = render(<SubagentScope client={server.client} sessionId="A"><Reading/></SubagentScope>);
  const reads = () => server.requests.filter(row => row.request.method === 'agent/statistics');
  await server.waitFor('agent/statistics', 2);
  await act(async () => { await server.client.release('A'); await server.client.attach('A'); });
  expect(reads()).toHaveLength(4);
  await act(async () => { for (const row of reads().slice(2)) server.socket.success(row.request, { type: 'agent_statistics', metrics: { ...agentMetrics, duration: { settled_ms: '999', active: null } } }); });
  expect(ui.getByText('999,999')).toBeTruthy();
  await act(async () => { for (const row of reads().slice(0, 2)) server.reply(row.request); });
  expect(ui.getByText('999,999')).toBeTruthy(); expect(reads()).toHaveLength(4);
});

it('failed detach retains T1 but Open and refresh cannot mint observation admission; explicit detach and attach recover', async () => {
  const server = new Server(); servers.push(server); server.snapshots.get('A')!.agents = Array.from({ length: 4 }, (_, i) => ({ ...agent, agent_id: `child-${i}` }));
  await server.attached('A'); server.held.add('agent/statistics'); server.held.add('session/detach');
  render(<SubagentScope client={server.client} sessionId="A"><span/></SubagentScope>);
  const reads = () => server.requests.filter(row => row.request.method === 'agent/statistics');
  await server.waitFor('agent/statistics', 2); const target = server.target('A');
  await act(async () => {
    const rejected = expect(server.client.release('A')).rejects.toThrow('detach refused');
    const opening = expect(server.client.attach('A')).rejects.toThrow('Release the retained attachment');
    server.socket.deliver({ jsonrpc: '2.0', id: (await server.waitFor('session/detach', 1)).id, error: { code: -32000, message: 'detach refused' } });
    const retry = await server.waitFor('session/detach', 2);
    expect(retry.params).toEqual({ target });
    server.socket.deliver({ jsonrpc: '2.0', id: retry.id, error: { code: -32000, message: 'detach refused' } });
    await rejected; await opening;
    for (const row of reads()) server.reply(row.request);
  });
  expect(server.client.getSnapshot().views.A).toMatchObject({ target, attachment: 'error', attachmentIntent: 'wanted' });
  expect(server.client.getSnapshot().views.A.attachmentObservation).toBeUndefined();
  expect(reads()).toHaveLength(2); expect(server.claims()).toHaveLength(1);
  await act(async () => { server.held.delete('session/detach'); server.held.delete('agent/statistics'); await server.client.release('A'); await server.client.attach('A'); });
  expect(reads()).toHaveLength(6); expect(server.target('A').attachment_id).not.toBe(target.attachment_id);
});

it('Release fences unsent meter requests waiting behind the real six-slot ordinary RPC lane', async () => {
  const server = new Server(); servers.push(server); server.snapshots.get('A')!.agents = [agent, { ...agent, agent_id: 'second' }];
  await server.attached('A'); server.held.add('session/statistics'); server.held.add('session/detach');
  const blockers = Array.from({ length: 6 }, () => server.client.request({ method: 'session/statistics', params: { session_id: 'A' } }, 'session_statistics'));
  const requests = server.requests.filter(row => row.request.method === 'session/statistics').slice(-6);
  render(<SubagentScope client={server.client} sessionId="A"><span/></SubagentScope>);
  let releasing!: Promise<void>;
  await act(async () => { releasing = server.client.release('A'); for (const row of requests) server.reply(row.request); await Promise.all(blockers); });
  expect(server.requests.filter(row => row.request.method === 'agent/statistics')).toHaveLength(0);
  await act(async () => { server.reply(await server.waitFor('session/detach', 1)); await releasing; });
  expect(server.requests.filter(row => row.request.method === 'agent/statistics')).toHaveLength(0);
});

it.each([1, 80])('mixed reader saturation defers %i stable Agent demands until capacity returns, without render retries', async count => {
  const { useSubagents } = await import('../src/app/agent/subagent-context');
  const server = new Server(); servers.push(server);
  server.snapshots.get('A')!.agents = Array.from({ length: count }, (_, i) => ({ ...agent, agent_id: `child-${i}` }));
  await server.attached('A');
  const held = ['session/statistics', 'server/info', 'session/settings', 'session/projections'] as const;
  for (const method of held) server.held.add(method);
  server.held.add('agent/statistics');
  const baseline = server.requests.length;
  const target = server.client.target('A');
  const blockers = Promise.all([
    ...Array.from({ length: 16 }, () => server.client.request({ method: 'session/statistics', params: { session_id: 'A' } }, 'session_statistics')),
    ...Array.from({ length: 16 }, () => server.client.request({ method: 'server/info', params: {} }, 'server_info')),
    ...Array.from({ length: 16 }, () => server.client.request({ method: 'session/settings', params: { session_id: 'A' } }, 'settings')),
    ...Array.from({ length: 14 }, () => server.client.request({ method: 'session/projections', params: { target, after: '0', limit: 1 } }, 'projections')),
  ]);
  const request = vi.spyOn(server.client, 'request');
  const attempts = () => request.mock.calls.filter(([op]) => op.method === 'agent/statistics');
  const reads = () => server.requests.filter(row => row.request.method === 'agent/statistics');
  function Reading() { const scope = useSubagents()!; return <output>{Object.keys(scope.metrics).length}:{Object.keys(scope.metricErrors).length}</output>; }
  const view = () => <SubagentScope client={server.client} sessionId="A"><Reading/></SubagentScope>;
  const ui = render(view());
  await act(async () => {});
  expect(attempts()).toHaveLength(Math.min(count, 2)); expect(reads()).toHaveLength(0);
  expect(ui.getByText('0:0')).toBeTruthy();
  for (let i = 0; i < 10; i++) ui.rerender(view());
  await act(async () => {});
  expect(attempts()).toHaveLength(Math.min(count, 2));
  await act(async () => {
    await expect(server.client.request({ method: 'turn/interrupt', params: { target, turnId: 'attempt-A' } }, 'cancellation_accepted'))
      .resolves.toMatchObject({ type: 'cancellation_accepted' });
  });
  expect(reads()).toHaveLength(0);
  const first = server.requests[baseline];
  await act(async () => { server.reply(first.request); });
  expect(attempts().length).toBeGreaterThan(Math.min(count, 2));
  expect(ui.getByText('0:0')).toBeTruthy();
  await act(async () => {
    for (const method of held) server.held.delete(method);
    for (const row of server.requests.slice(baseline + 1)) if (held.some(method => method === row.request.method)) server.reply(row.request);
    await blockers;
  });
  let maximum = 0;
  for (let i = 0; i < count; i++) {
    await server.waitFor('agent/statistics', i + 1);
    maximum = Math.max(maximum, reads().length - i);
    await act(async () => { server.reply(reads()[i].request); });
  }
  expect(reads()).toHaveLength(count); expect(new Set(reads().map(row => (row.request.params as { agent_id: string }).agent_id)).size).toBe(count);
  expect(maximum).toBe(Math.min(count, 2)); expect(ui.getByText(`${count}:0`)).toBeTruthy();
  await act(async () => { server.snapshots.get('A')!.agents = server.snapshots.get('A')!.agents!.map(row => ({ ...row })); await server.client.refresh('A'); });
  for (let i = 0; i < 10; i++) ui.rerender(view());
  expect(reads()).toHaveLength(count);
  request.mockRestore();
});

it('native task titles identify returns while the direct parent uses the ordinary user bubble and actions', async () => {
  const server = new Server(); servers.push(server); await server.attached('A');
  server.snapshots.get('A')!.agents = [{ ...agent, agent: 'explore', title: 'Verify source documents' }]; await server.client.refresh('A');
  const ui = render(<SubagentScope client={server.client} sessionId="A"><AgentTranscript snapshot={{ ...snapshot(), transcript: { entries: [{ cursor: '1', item: { type: 'message', message: report } }] } }}/></SubagentScope>);
  expect(ui.getByRole('button', { name: /Message from Verify source documents/ })).toBeTruthy();
  const task: MessageBlock = { ...report, timestamp: '2026-10-08T07:15:00Z', source: { agent: { agent_id: agent.parent_agent_id } } };
  ui.rerender(<AgentConversationContext value={agent}><AgentTranscript snapshot={{ ...snapshot(), transcript: { entries: [{ cursor: '2', item: { type: 'message', message: task } }] } }}/></AgentConversationContext>);
  const bubble = ui.getByRole('article', { name: 'Message from parent agent' });
  expect(bubble.textContent).toContain('**Research result**'); expect(bubble.querySelector('strong')).toBeNull();
  expect(ui.queryByRole('button', { name: /Message from parent agent/ })).toBeNull();
  expect(ui.container.querySelector('[data-inbound-source]')).toBeNull();
  expect(ui.container.querySelector('[data-chat-flow-kind="user"]')).toBeTruthy();
  expect(ui.getByRole('button', { name: 'Copy' })).toBeTruthy();
  expect(ui.container.querySelector('time')?.dateTime).toBe(task.timestamp);
  expect(task.source).toEqual({ agent: { agent_id: agent.parent_agent_id } });
});

it('keeps a delegated task attributed and copyable without a human bubble', () => {
  const task: MessageBlock = { ...report, source: { agent: { agent_id: agent.parent_agent_id } } };
  const entry = { cursor: '2', inbound: { trigger: 'continuation' as const, followup: true }, item: { type: 'message' as const, message: task } };
  const ui = render(<AgentConversationContext value={agent}><AgentTranscript snapshot={{ ...snapshot(), transcript: { entries: [entry] } }}/></AgentConversationContext>);
  const article = ui.getByRole('article', { name: 'Message from parent agent' });
  expect(article.querySelector('[data-turn-trigger]')?.textContent).toContain('Turn started by Parent agent');
  expect(ui.getByRole('button', { name: 'Copy' })).toBeTruthy();
  expect(ui.container.querySelector('[data-chat-flow-kind="user"]')).toBeNull();
});

it('replays a deferred parent task with its original attribution and complete copy across pages', async () => {
  const server = new Server(); servers.push(server); await server.attached('A');
  const base = snapshot(agent.child_conversation_id), cut = { ...checkpoint(base).read_cut, activation_id: agent.activation_id };
  const descriptor = {
    identity: 'delegated', locator: { type: 'by_ledger_position' as const, position: 17 }, role: 'user' as const, kind: 'queued_message' as const,
    agent_id: agent.parent_agent_id, source_label: 'agent', inbound: { trigger: 'continuation' as const, followup: true },
    block_count: '33', tool_call_count: '0', tool_calls: [], content: [],
    collections: [{ domain: 'messages.ledger:17.blocks', revision: '1', total: '33', loaded: '0', next_offset: '0' }],
  };
  const transcript = { entries: [], deferred_entries: [{ offset: '17', identity: 'delegated', value: descriptor, deferred: true, content: [] }] };
  const texts = Array.from({ length: 33 }, (_, i) => 'Part ' + i + '.');
  server.handlers.set('conversation/checkpointPage', request => {
    if (request.method !== 'conversation/checkpointPage') throw Error('Unexpected read');
    const { domain, offset, agent_id } = request.params;
    expect([domain, agent_id]).toEqual(['messages.ledger:17.blocks', agent.agent_id]);
    const items = texts.slice(offset, offset + 32).map((text, i) => ({ offset: String(offset + i), identity: 'text', value: { type: 'text', text }, content: [], deferred: false }));
    return { type: 'checkpoint_page', page: { read_cut: cut, cursor: cut.revision, domain, total: '33', items, next_offset: offset ? null : '32', collections: [] } };
  });
  const copy = vi.fn();
  const clipboard = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: copy } });
  try {
    const replay = () => render(<AgentConversationContext value={agent}><JournalSourceProvider source={{ client: server.client, target: server.target('A'), agentId: agent.agent_id, cut: () => cut, owned: () => true }} messages={[]} transcript={transcript}>
      <AgentTranscript snapshot={{ ...base, message_descriptors: [descriptor], transcript }}/>
    </JournalSourceProvider></AgentConversationContext>);
    for (const time of [1, 2]) {
      const ui = replay();
      const article = ui.getByRole('article', { name: 'Message from parent agent' });
      expect(article.querySelector('[data-turn-trigger]')?.textContent).toContain('Turn started by Parent agent');
      fireEvent.click(ui.getByRole('button', { name: /Turn started by Parent agent/ }));
      await ui.findByText('Part 0.');
      fireEvent.click(ui.getByRole('button', { name: 'Copy' }));
      await waitFor(() => expect(copy).toHaveBeenCalledTimes(time));
      expect(copy).toHaveBeenLastCalledWith(texts.join(''));
      ui.unmount();
    }
  } finally {
    if (clipboard) Object.defineProperty(navigator, 'clipboard', clipboard);
    else Reflect.deleteProperty(navigator, 'clipboard');
  }
});

it('a parent canonical head keeps its bubble, time and Copy when the native transcript catches up', () => {
  const task: MessageBlock = { role: 'user', id: 'parent-task', source: { agent: { agent_id: agent.parent_agent_id } }, timestamp: '2026-10-08T07:15:00Z', content: [{ type: 'text', text: 'Delegated task\n\nKeep the original line breaks.' }] };
  const s = { ...snapshot(), messages: [task] };
  const ui = render(<AgentConversationContext value={agent}><AgentTranscript snapshot={s}/></AgentConversationContext>);
  const before = ui.getByRole('article', { name: 'Message from parent agent' });
  const copy = ui.getByRole('button', { name: 'Copy' });
  expect(before.textContent).toContain('Delegated task\n\nKeep the original line breaks.');
  expect(ui.container.querySelector('time')?.dateTime).toBe(task.timestamp);
  ui.rerender(<AgentConversationContext value={agent}><AgentTranscript snapshot={{ ...s, transcript: { entries: [{ cursor: '1', item: { type: 'message', message: task } }] } }}/></AgentConversationContext>);
  expect(ui.getByRole('article', { name: 'Message from parent agent' })).toBe(before);
  expect(ui.getByRole('button', { name: 'Copy' })).toBe(copy);
  expect(ui.container.querySelectorAll('[data-chat-flow-kind="user"]')).toHaveLength(1);
});

it('nested children match only their direct parent; sibling reports stay disclosures and runtime context is a hidden row', () => {
  const nested = { ...agent, agent_id: 'grandchild', parent_agent_id: 'child' };
  const ui = render(<AgentConversationContext value={nested}><Message message={report}/></AgentConversationContext>);
  expect(ui.getByRole('article', { name: 'Message from parent agent' })).toBeTruthy();
  ui.rerender(<AgentConversationContext value={nested}><Message message={{ ...report, source: { agent: { agent_id: 'sibling' } } }}/></AgentConversationContext>);
  expect(ui.queryByRole('article')).toBeNull(); expect(ui.container.querySelector('[data-inbound-source="agent"]')).toBeTruthy();
  ui.rerender(<AgentConversationContext value={nested}><Message message={{ ...report, kind: { context: 'native_environment' } }}/></AgentConversationContext>);
  expect(ui.queryByRole('article')).toBeNull(); expect(ui.container.textContent).toBe('');
});

it('T20 resident Child views have an eight-view bound and require explicit close without evicting drafts', async () => {
  const { useSubagents } = await import('../src/app/agent/subagent-context');
  const server = new Server(); servers.push(server); await server.attached('A');
  server.held.add('agent/status');
  function Views() {
    const scope = useSubagents()!;
    return <><output>{scope.opened.map(value => value.agent_id).join(',')}</output>
      <span>{scope.full ? 'capacity reached' : 'capacity available'}</span>
      <span data-testid="selected">{scope.selected?.agent_id ?? 'parent'}</span>
      {Array.from({length:9}, (_, index) => <button key={index} onClick={() => scope.open(`older-${index}`, {...agent, agent_id:`older-${index}`})}>Open older {index}</button>)}
      <button onClick={() => scope.close('older-0')}>Close oldest</button></>;
  }
  const ui = render(<SubagentScope client={server.client} sessionId="A"><Views/></SubagentScope>);
  for (let index=0;index<8;index++) fireEvent.click(ui.getByText(`Open older ${index}`));
  expect(ui.getByRole('status').textContent?.split(',')).toHaveLength(8);
  fireEvent.click(ui.getByText('Open older 8'));
  expect(ui.getByText('capacity reached')).toBeTruthy();
  expect(ui.getByTestId('selected').textContent).toBe('older-7');
  expect(ui.getByRole('status').textContent).toContain('older-0');
  fireEvent.click(ui.getByText('Close oldest'));
  fireEvent.click(ui.getByText('Open older 8'));
  expect(ui.getByText('capacity available')).toBeTruthy();
  expect(ui.getByTestId('selected').textContent).toBe('older-8');
  expect(ui.getByRole('status').textContent?.split(',')).toHaveLength(8);
  expect(ui.getByRole('status').textContent).not.toContain('older-0');
  expect(server.requests.filter(row=>row.request.method==='agent/status')).toHaveLength(1);
});

it('T11/T18 off-head header reads fence a closed view and retain physical occupancy through reopen', async () => {
  const { useSubagents } = await import('../src/app/agent/subagent-context');
  const server=new Server(); servers.push(server); await server.attached('A');
  server.held.add('agent/status'); server.held.add('agent/statistics');
  const initial={...agent,agent_id:'older',title:'Initial view'};
  const reopened={...initial,title:'Reopened view',activation_id:'activation-new'};
  function Views() {
    const scope=useSubagents()!;
    return <><output data-testid="header">{scope.opened[0]?.title}:{scope.opened[0]?.activation_id}</output>
      <button onClick={()=>scope.open('older',initial)}>Open old view</button>
      <button onClick={()=>{scope.close('older');scope.open('older',reopened);}}>Reopen view</button></>;
  }
  const ui=render(<SubagentScope client={server.client} sessionId="A"><Views/></SubagentScope>);
  await act(async()=>fireEvent.click(ui.getByText('Open old view')));
  const first=await server.waitFor('agent/status',1);
  await act(async()=>fireEvent.click(ui.getByText('Reopen view')));
  expect(server.requests.filter(row=>row.request.method==='agent/status')).toHaveLength(1);
  const cut=server.client.getSnapshot().views.A.checkpoint!.read_cut;
  const page=(header:RuntimeClientAgent)=>({type:'domain_page' as const,page:{cursor:'0',read_cut:{...cut,domain_revisions:{...cut.domain_revisions,agents:'0'}},domain:'agents',total:'1',items:[{offset:'0',identity:'older',value:header,content:[],deferred:false}],next_offset:null}});
  await act(async()=>server.socket.success(first,page({...initial,title:'Late obsolete title'})));
  expect(ui.getByTestId('header').textContent).toBe('Reopened view:activation-new');
  const second=await server.waitFor('agent/status',2);
  await act(async()=>server.socket.success(second,page({...reopened,title:'Current native title'})));
  expect(ui.getByTestId('header').textContent).toBe('Current native title:activation-new');
});

it('folds settled jobs before agents and preserves four live rows in each folded group', () => {
  expect(panelFolds(8, 0, 11, 0)).toMatchObject({ foldJobs: true, foldAgents: false });
  expect(panelFolds(8, 0, 2, 0)).toMatchObject({ foldJobs: false, foldAgents: false });
  expect(panelFolds(11, 6, 8, 5)).toEqual({ limit: 4, foldJobs: true, foldAgents: true });
  expect(panelFolds(3, 1, 10, 10)).toMatchObject({ foldJobs: true, foldAgents: true });
});

it('shows all ten root agents and preserves waiting reasons when opening a child', () => {
  const server = new Server(); servers.push(server);
  function Panel() {
    return <SubagentsSection activities={usePanelActivities(server.client, 'A')}/>;
  }
  const open = vi.fn();
  const waiting: RuntimeClientAgent = { ...agent, agent_id: 'waiting', title: 'Review', state: 'active', activation_state: 'running',
    observation: { ...agent.observation, activity: { type: 'waiting', on: { type: 'approval' } } } };
  const workers = Array.from({ length: 6 }, (_, index) => ({ ...waiting, agent_id: `worker-${index}`, title: `Worker ${index}`, observation: agent.observation }));
  const agents: RuntimeClientAgent[] = [...workers, agent, waiting, { ...agent, agent_id: 'offline', state: 'unavailable' },
    { ...agent, agent_id: 'nested', parent_agent_id: 'waiting' }, { ...agent, agent_id: 'failed', activation_state: 'failed' }];
  const ui = render(<SubagentContext value={{ client: {} as never, agents, open, close: vi.fn(), opened: [], metrics: {}, metricErrors: {}, sessionId: 'A' }}>
    <Panel/>
  </SubagentContext>);
  const toggle = ui.getByRole('button', { name: '10 subagents' });
  expect(toggle.textContent).toContain('10');
  expect(ui.getAllByRole('listitem')).toHaveLength(10);
  fireEvent.click(toggle);
  expect(ui.queryByRole('list')).toBeNull();
  fireEvent.click(toggle);
  fireEvent.click(ui.getByRole('button', { name: 'Review Waiting for approval' }));
  expect(open).toHaveBeenCalledExactlyOnceWith('waiting');
});

it.each([
  ['succeeded', 'Subagent completed the task'],
  ['cancelled', 'Subagent task stopped'],
  ['failed', 'Subagent failed'],
  ['timed_out', 'Subagent timed out'],
  ['limit_exceeded', 'Subagent reached its limit'],
  ['interrupted', 'Subagent interrupted'],
] as const)('labels a %s terminal report in both delivery positions', (state, title) => {
  const child = { ...agent, activation_state: state, title: 'Check build: run a very long task with private details' };
  const message: MessageBlock = { ...report, id: 'subagent-activation-terminal', source: state === 'succeeded' ? report.source : 'runtime' };
  const draw = (followup: boolean, activation = 'activation') =>
    <SubagentContext value={{ client: {} as never, agents: [{ ...child, activation_id: activation }], open: vi.fn(), close: vi.fn(), opened: [], metrics: {}, metricErrors: {} }}>
      <Message message={message} inbound={{ trigger: 'actionable', followup }}/>
    </SubagentContext>;
  const ui = render(draw(false));
  expect(ui.container.textContent).toContain('subagent-settled');
  expect(ui.container.textContent).toContain('Check build');
  expect(ui.container.textContent).not.toContain('private details');
  expect(ui.container.querySelector('[data-turn-trigger]')).toBeNull();
  fireEvent.click(ui.getByRole('button', { expanded: false }));
  expect(ui.container.querySelector('[data-injection-body]')?.textContent).toContain('Research result');
  ui.rerender(draw(true));
  fireEvent.click(ui.getByRole('button', { name: title }));
  expect(ui.container.textContent).toContain('Check build');
  expect(ui.container.textContent).toContain('Research result');
  expect(ui.container.textContent).not.toContain('Action required');
  ui.rerender(draw(true, 'later'));
  expect(ui.getByRole('button', { name: state === 'succeeded' ? title : 'Subagent task ended' })).toBeTruthy();
});
