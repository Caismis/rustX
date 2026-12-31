import { JournalSourceProvider } from '../src/app/agent/ObservationSource';
import { checkpointSnapshot, statusIdentity } from '../../protocol/app-server/projection';
import { translator } from '../src/locale/translation';
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import type { AgentStatusView, MessageBlock, RuntimeClientSnapshot, RuntimeClientStatusSection, RuntimeClientTranscriptEntry, UserMessageBlock } from '../../protocol/app-server/v108';
import { App } from '../src/app/App';
import { AgentTranscript } from '../src/app/agent/AgentTranscript';
import { isRoutineStatus, agentStatusFacets, agentStatusAnchor, agentStatusPlacement, isRuntimeStatusContext, statusesAt } from '../src/bindings/agent-status';
import { todoDock } from '../src/bindings/composer-context';
import { replaceTranscript } from '../src/client/transcript';
import { Server, snapshot, checkpoint, readingWindow, readCut, domainReceipt } from './fixture';

let server: Server;
afterEach(() => { cleanup(); server?.client.disconnect(); localStorage.clear(); });

const status = (id: string, opportunities: AgentStatusView['opportunities'], sections: RuntimeClientStatusSection[] = [{ type: 'temporal', reasons: ['first_request'], current_time: '2026-09-14T10:42:00Z', timezone: 'UTC' }]): AgentStatusView =>
  ({ attempt_id: 'attempt-A', turn: 1, status_message_id: id, opportunities, sections, rendered: `<status id="${id}">rendered prose ${id}</status>` });
const fresh = (target: string): AgentStatusView['opportunities'] => ({ fresh_inbound: { target_message_id: target } });
const batch = (cursor: string): AgentStatusView['opportunities'] => ({ post_tool_batch: { transcript_anchor: cursor } });
const todoSection = (subject: string): RuntimeClientStatusSection =>
  ({ type: 'todo', reason: 'stale', current: { content: `Doing ${subject}`, status: 'in_progress' }, tasks: [], active_count: 1, completed_count: 0, omitted_count: 0 });

const user = (id: string, cursor: string, text = `Ask ${id}`): RuntimeClientTranscriptEntry =>
  ({ cursor, item: { type: 'message', message: { role: 'user', id, source: 'human', content: [{ type: 'text', text }] } } });
const assistant = (id: string, cursor: string, text = `Answer ${id}`): RuntimeClientTranscriptEntry =>
  ({ cursor, item: { type: 'message', message: { role: 'assistant', id, content: [{ type: 'text', text }, { type: 'tool_call', id: `call-${id}`, tool_id: 'bash', name: 'bash', arguments: {} }] } },
    tool_calls: [{committed_result_deferred:false,occurrence:{locator:{type:'by_message_id' as const,message_id:id},block_index:1},assembly_complete:true, message_id: id, block_index: 1, call_id: `call-${id}`, tool_id: 'bash', name: 'bash', state: { type: 'settled', arguments: "{}", result: { status: { type: 'success' }, duration_ms: "1", content: [{ type: 'text', text: 'native tool output' }] } } }] });
const toolResult = (id: string, cursor: string, assistantId: string): RuntimeClientTranscriptEntry =>
  ({ cursor, item: { type: 'message', message: { role: 'tool', id, occurrence: { assistant_message_id: assistantId, block_index: 1 }, tool_call_id: `call-${assistantId}`, tool_id: 'bash', result: { status: { type: 'success' }, duration_ms: "1", content: [{ type: 'text', text: 'native tool output' }] } } } });

const CONVERSATION = () => [user('u1', '1'), assistant('a1', '2'), toolResult('t1', '3', 'a1')];
const withTranscript = (entries: RuntimeClientTranscriptEntry[], statuses: AgentStatusView[], base = snapshot()): RuntimeClientSnapshot =>
  ({ ...base, transcript: { entries }, statuses });

const annotations = (container: HTMLElement) => [...container.querySelectorAll('[data-agent-status]')].map(node =>
  [node.getAttribute('data-agent-status'), node.closest('[data-chat-anchor-key]')?.getAttribute('data-chat-anchor-key')]);
const anchorKeys = (container: HTMLElement) => [...container.querySelectorAll('[data-chat-anchor-key]')].map(node => node.getAttribute('data-chat-anchor-key'));

describe('single-anchor Agent Status placement', () => {
  it('R01: a FreshInbound composition renders once under its exact inbound message', () => {
    const ui = render(<AgentTranscript snapshot={withTranscript(CONVERSATION(), [status('s1', fresh('u1'))])} />);
    expect(annotations(ui.container)).toEqual([['s1', 'message:u1']]);
    expect(ui.container.querySelectorAll('[data-agent-status="s1"]')).toHaveLength(1);
    expect(within(ui.container.querySelector('[data-chat-anchor-key="message:a1"]') as HTMLElement).queryByRole('note')).toBeNull();
  });

  it('R02: a PostToolBatch composition renders once after its exact transcript cursor, including a suppressed Tool body', () => {
    const ui = render(<AgentTranscript snapshot={withTranscript(CONVERSATION(), [status('s2', batch('3'))])} />);
    expect(annotations(ui.container)).toEqual([['s2', 'message:t1']]);
    expect(anchorKeys(ui.container)).toEqual(['message:u1', 'message:a1', 'message:t1']);
    const slot = ui.container.querySelector('[data-chat-anchor-key="message:t1"]') as HTMLElement;
    expect(within(slot).getByRole('note', { name: 'Agent Status' })).toBeTruthy();
    expect(slot.textContent).not.toContain('native tool output');
    expect(ui.container.querySelectorAll('[data-tool-call-id]')).toHaveLength(1);
  });

  it('R02: a batch that committed no visible transcript item is unplaced and draws nothing', () => {
    const unplaced = status('s0', { post_tool_batch: { transcript_anchor: null } });
    expect(agentStatusAnchor(unplaced)).toEqual({ kind: 'unplaced' });
    const ui = render(<AgentTranscript snapshot={withTranscript(CONVERSATION(), [unplaced, status('sx', {})])} />);
    expect(annotations(ui.container)).toEqual([]);
  });

  it('R03: both opportunities render once at FreshInbound, never also at the batch anchor', () => {
    const both = status('s3', { ...fresh('u1'), ...batch('3') });
    expect(agentStatusAnchor(both)).toEqual({ kind: 'inbound_message', messageId: 'u1' });
    const ui = render(<AgentTranscript snapshot={withTranscript(CONVERSATION(), [both])} />);
    expect(annotations(ui.container)).toEqual([['s3', 'message:u1']]);
  });

  it('R03: an off-page FreshInbound target never falls back to an on-page batch anchor', () => {
    const both = status('s3', { ...fresh('u0'), ...batch('3') });
    const page = [assistant('a1', '2'), toolResult('t1', '3', 'a1')];
    const ui = render(<AgentTranscript snapshot={withTranscript(page, [both])} />);
    expect(annotations(ui.container)).toEqual([]);
    ui.rerender(<AgentTranscript snapshot={withTranscript([user('u0', '0'), ...page], [both])} />);
    expect(annotations(ui.container)).toEqual([['s3', 'message:u0']]);
  });

  it('R04: an off-page anchor relocates to nothing, and paging it in places it correctly', () => {
    const statuses = [status('old', fresh('u0')), status('new', batch('3'))];
    const page = CONVERSATION();
    const ui = render(<AgentTranscript snapshot={withTranscript(page, statuses)} history={replaceTranscript({ entries: page, next_cursor: '0' })} />);
    expect(annotations(ui.container)).toEqual([['new', 'message:t1']]);
    const earlier = [user('u0', '0'), ...page];
    ui.rerender(<AgentTranscript snapshot={withTranscript(page, statuses)} history={replaceTranscript({ entries: earlier })} />);
    expect(annotations(ui.container)).toEqual([['old', 'message:u0'], ['new', 'message:t1']]);
  });

  it('R06: compositions resolving to one transcript position keep runtime composition order and render once each', () => {
    const statuses = [status('first', batch('1')), status('second', fresh('u1')), status('third', batch('1'))];
    const ui = render(<AgentTranscript snapshot={withTranscript(CONVERSATION(), statuses)} />);
    expect(annotations(ui.container)).toEqual([['first', 'message:u1'], ['second', 'message:u1'], ['third', 'message:u1']]);
  });

  it('keeps time and healthy observations in details and surfaces waiting tasks and warnings', () => {
    const background: RuntimeClientStatusSection = { type: 'background_executions', executions: [], omitted_count: 0, evidence: { jobs: [], delegates: [{ agent_id: '1', subagent_id: 's1', agent: 'Research' }] } };
    expect(isRoutineStatus(status('clock', fresh('u1')))).toBe(true);
    expect(isRoutineStatus(status('healthy', fresh('u1'), [background]))).toBe(true);
    background.evidence.delegates[0].waiting_for = 'approval';
    expect(isRoutineStatus(status('waiting', fresh('u1'), [background]))).toBe(false);
    expect(isRoutineStatus(status('todo', fresh('u1'), [todoSection('Review')]))).toBe(false);
  });

  it('groups restored evidence once with the last visible checkpoint before its anchor', () => {
    const restored = status('restored', batch('3'), [{ type: 'temporal', reasons: ['after_compaction'], current_time: '2026-09-14T10:42:00Z' }]);
    const placement = agentStatusPlacement([restored, restored], ['1', '3', '4'].map(id => ({ head: { activation_id: id, transcript_anchor: id } })), CONVERSATION());
    expect(placement.byCompaction.get('3')?.map(row => row.status)).toEqual([restored]);
    expect(statusesAt(placement, { cursor: '3' })).toEqual([]);
  });

  it('R05: repeated observation of one status_message_id yields one annotation', () => {
    const once = status('s1', fresh('u1'));
    const twice = agentStatusPlacement([once, { ...once, sections: [todoSection('restated')] }, status('s2', fresh('u1'))]);
    expect(twice.byMessageId.get('u1')?.map(anchored => anchored.status.status_message_id)).toEqual(['s1', 's2']);
    const ui = render(<AgentTranscript snapshot={withTranscript(CONVERSATION(), [once, once])} />);
    expect(annotations(ui.container)).toEqual([['s1', 'message:u1']]);
  });

  it('names the injection source and reveals the original model input and reasons', () => {
    const ui = render(<AgentTranscript snapshot={withTranscript(CONVERSATION(), [status('s1', fresh('u1'), [todoSection('Ship the dock'), { type: 'background_executions', evidence: { jobs: [], delegates: [] }, executions: [{ job_id: 'e1', tool_name: 'bash', state: 'running' }], omitted_count: 1 }])])} />);
    const note = screen.getByRole('note', { name: 'Agent Status' });
    const toggles = within(note).getAllByRole('button', { expanded: false });
    expect(toggles).toHaveLength(2);
    const [todo, background] = toggles;
    expect(within(todo).getByText('todo')).toBeTruthy();
    expect(within(background).getByText('background')).toBeTruthy();
    expect(ui.container.textContent).not.toContain('rendered prose');
    fireEvent.click(todo);
    expect(note.textContent).toContain('Doing Ship the dock');
    expect(note.textContent).not.toContain('bash');
    fireEvent.click(background);
    const sections = [...note.querySelectorAll('[data-status-section]')].map(node => node.getAttribute('data-status-section'));
    expect(sections).toEqual(['todo', 'background_executions']);
    expect(note.textContent).toContain('Doing Ship the dock');
    expect(note.textContent).toContain('bash · running');
    expect(note.textContent).toContain('… and 1 more');
    expect(note.textContent).toContain('Todo progress is stale');
    fireEvent.click(todo);
    expect(note.textContent).not.toContain('Doing Ship the dock');
    expect(background.getAttribute('aria-expanded')).toBe('true');
    expect(note.textContent).toContain('bash · running');
    expect(note.textContent).not.toContain('rendered prose');
  });

  it('separates skill, direct tool and namespace updates in one capability reminder', () => {
    const annotation = status('capabilities', fresh('u1'), [{ type: 'code_mode', changes: [
      { kind: 'withdrawn_direct', name: 'read' },
      { kind: 'removed_skill', name: 'sample' },
      { kind: 'removed_namespace', name: 'mcp__docs' },
    ] }]);
    render(<AgentTranscript snapshot={withTranscript(CONVERSATION(), [annotation])} />);
    const note = screen.getByRole('note', { name: 'Agent Status' });
    expect(within(note).getByText('tools')).toBeTruthy();
    expect(within(note).getByText('code_mode')).toBeTruthy();
    fireEvent.click(within(note).getByText('skills'));
    expect(note.textContent).toContain('sample');
    expect(note.textContent).not.toContain('mcp__docs');
  });

  it('names code mode even when the composition has no task or time details', () => {
    render(<AgentTranscript snapshot={withTranscript(CONVERSATION(), [status('code', fresh('u1'), [{ type: 'code_mode', changes: [] }])])} />);
    const note = screen.getByRole('note', { name: 'Agent Status' });
    expect(within(note).getByText('code_mode')).toBeTruthy();
  });

  it.each(['2', '3'])('keeps code_mode after its tool at cursor %s through streaming and collapse', cursor => {
    const annotation = status('code', batch(cursor), [{ type: 'code_mode', changes: [] }]);
    const base = snapshot();
    const turn = (completed: boolean): RuntimeClientSnapshot => {
      const owner = { conversation_id: base.conversation_id, attempt_id: 'attempt-A', attempt_id_source: null,
        outcome: completed ? 'completed' as const : 'running' as const, control_cursor: '2', message_count: 3, tool_call_count: 2,
        final_message_id: completed ? 'answer' : null, final_message_locator: null, final_message_id_deferred: false, final_message_id_source: null };
      const second = assistant('a2', '4');
      if (second.item.type === 'message' && second.item.message.role === 'assistant') {
        second.item.message.content[0] = { type: 'reasoning', text: 'Next reasoning' };
      }
      const entries = [user('u1', '1'), ...[assistant('a1', '2'), toolResult('t1', '3', 'a1'), second].map(entry => ({ ...entry, turn_process: owner }))];
      const current = withTranscript(entries, [annotation], base);
      if (completed) entries.push({ cursor: '5', turn_process: owner, item: { type: 'message', message: { role: 'assistant', id: 'answer', content: [{ type: 'text', text: 'Final answer' }] } } });
      else current.attempt = { attempt_id: 'attempt-A', turn: 2, phase: { type: 'running' }, in_flight: { message_id: 'answer', blocks: [{ type: 'text', block_index: 0, text: 'Streaming answer' }] } };
      return current;
    };
    const ui = render(<AgentTranscript snapshot={turn(false)}/>);
    const note = () => ui.container.querySelector('[data-agent-status="code"]')!;
    const checkOrder = () => {
      const group = note().closest('[data-step-process-content]');
      expect(group).toBeTruthy();
      expect(note().previousElementSibling?.querySelector('[data-tool-call-id="call-a1"]')).toBeTruthy();
      expect(note().nextElementSibling?.querySelector('[data-tool-call-id="call-a2"]')).toBeTruthy();
      expect(ui.container.querySelectorAll('[data-agent-status="code"]')).toHaveLength(1);
    };
    checkOrder();
    const liveNote = note();
    ui.rerender(<AgentTranscript snapshot={turn(true)}/>);
    expect(note()).toBe(liveNote);
    checkOrder();
    const toggle = ui.container.querySelector<HTMLButtonElement>('[data-turn-process]')!;
    if (toggle.getAttribute('aria-expanded') === 'true') fireEvent.click(toggle);
    expect(note().closest('[hidden]')).toBeTruthy();
    expect(screen.getByText('Final answer').closest('[hidden]')).toBeNull();
    fireEvent.click(toggle);
    const step = note().closest('[data-step-process]')!;
    if (note().closest('[hidden]')) fireEvent.click(step.querySelector('button')!);
    expect(note().closest('[hidden]')).toBeNull();
  });

  it('is a subordinate annotation, not a conversation speaker or a response with actions', () => {
    const ui = render(<AgentTranscript snapshot={withTranscript(CONVERSATION(), [status('s1', fresh('u1'))])} />);
    expect(ui.container.querySelectorAll('[aria-label="Your message"]')).toHaveLength(1);
    expect(ui.container.querySelectorAll('[data-chat-anchor-key="message:a1"]')).toHaveLength(1);
    expect(ui.container.querySelectorAll('[aria-label="Assistant response"]')).toHaveLength(2);
    const note = screen.getByRole('note', { name: 'Agent Status' });
    expect(note.closest('[aria-label="Your message"], [data-assistant-message]')).toBeNull();
    expect(within(note).queryByRole('button', { name: 'Copy' })).toBeNull();
  });

  it('keeps the streaming response, its position and the transcript paging controls intact', () => {
    const live: RuntimeClientSnapshot = { ...withTranscript(CONVERSATION(), [status('s2', batch('3'))]),
      attempt: { attempt_id: 'attempt-A', turn: 2, phase: { type: 'running' }, in_flight: { message_id: 'live', blocks: [{ type: 'text', block_index: 0, text: 'Still answering' }] } } };
    const ui = render(<AgentTranscript snapshot={live} history={replaceTranscript({ entries: CONVERSATION(), next_cursor: '0' })} loadEarlier={() => {}} />);
    expect(screen.getByRole('button', { name: 'Load earlier' })).toBeTruthy();
    expect(screen.getByLabelText('Streaming response').textContent).toContain('Still answering');
    expect(anchorKeys(ui.container)).toEqual(['message:u1', 'message:a1', 'message:t1', 'message:live']);
    expect([...ui.container.querySelectorAll('[data-chat-turn-owner]')].map(row => row.getAttribute('data-chat-turn-owner'))).toEqual(['turn:["conversation-A","attempt-A"]']);
    expect(annotations(ui.container)).toEqual([['s2', 'message:t1']]);
  });
});

describe('Agent Status has one representation, and current Todo is never read from it', () => {
  const context = (id: string, kind: UserMessageBlock['kind'], text: string): MessageBlock =>
    ({ role: 'user', id, source: 'runtime', kind, content: [{ type: 'text', text }] });
  const agentStatusMessage = context('ctx-status', { context: { agent_status: { generated_at: '2026-09-14T10:42:00Z', modules: ['time'], compaction_generation: '0', time_reasons: ['first_request'], timezone: 'UTC' } } }, 'Todo A is in progress');
  const environment = context('ctx-env', { context: 'extension_environment' }, 'Environment context');

  it('the canonical Agent Status Context message never reappears through generic Context chrome', () => {
    expect(isRuntimeStatusContext(agentStatusMessage)).toBe(true);
    expect(isRuntimeStatusContext(environment)).toBe(false);
    const base = withTranscript(CONVERSATION(), [status('s1', fresh('u1'), [todoSection('Todo A')])]);
    const ui = render(<AgentTranscript snapshot={{ ...base, messages: [agentStatusMessage, environment] }} />);
    expect(screen.queryByText('Current context')).toBeNull();
    expect(ui.container.textContent).not.toContain('Environment context');
    expect(annotations(ui.container)).toEqual([['s1', 'message:u1']]);
    expect(ui.container.textContent).not.toContain('Todo A is in progress');
  });

  it('a snapshot whose only Todo evidence is Agent Status history still has no current Todo dock', () => {
    const historical = withTranscript(CONVERSATION(), [status('s1', fresh('u1'), [todoSection('Todo A')])]);
    expect(todoDock(historical)).toEqual({ kind: 'absent' });
    expect(todoDock({ ...historical, todos: { todos: [], counts: { pending: 0, inProgress: 0, completed: 0 } } })).toEqual({ kind: 'current', tasks: [] });
  });

  it('placement reads only opportunity facts, never sections, prose or arrival order', () => {
    const placement = agentStatusPlacement([status('s1', fresh('u1'), [todoSection('Todo A')]), status('s2', batch('3'))]);
    expect(statusesAt(placement, { messageId: 'u1', cursor: '1' }).map(item => item.status_message_id)).toEqual(['s1']);
    expect(statusesAt(placement, { messageId: 't1', cursor: '3' }).map(item => item.status_message_id)).toEqual(['s2']);
    expect(statusesAt(placement, { messageId: 'a1', cursor: '2' })).toEqual([]);
  });
});

describe('cold attach, live folding and resync converge on one placement', () => {
  const statuses = [status('s1', fresh('u1'), [todoSection('Todo A')]), status('s2', batch('3'))];
  const full = () => withTranscript(CONVERSATION(), statuses, { ...snapshot(), todos: { todos: [{ content: 'Todo A', status: 'in_progress' }], counts: { pending: 0, inProgress: 1, completed: 0 } } });
  const mount = async (initial: RuntimeClientSnapshot, holdHistory = false) => {
    server = new Server(); if (holdHistory) server.held.add('session/history'); server.snapshots.set('A', initial);
    await server.attached('A');
    localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: 'ws://127.0.0.1:8080/', openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
    await act(async () => { render(<App client={server.client} workspaceHost={server.workspaceHost} />); });
  };
  const transcript = () => document.querySelector('[aria-label="Canonical conversation"]') as HTMLElement;

  it('places the resident status at its message before any execution attachment', async () => {
    server = new Server();
    server.idleHistory.add('A');
    server.handlers.set('session/historyPage', () => ({ type: 'checkpoint_page', page: domainReceipt('projections', []).page }));
    const data = withTranscript(Array.from({ length: 90 }, (_, i) => user('u' + (i + 1), String(i + 1))), [status('latest', fresh('u90'))]);
    const read = { ...readCut('conversation-A'), through: '1000', journal: '1000', transcript: '1000' };
    data.transcript.source_cut = { read, inherited_through: '0', ledger_through: '0', surface_revision: '0', transcript_total: '0' };
    server.snapshots.set('A', data);
    await server.connect();
    localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: server.client.getSnapshot().endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
    await act(async () => { render(<App client={server.client} workspaceHost={server.workspaceHost} />); });
    const placement = [['latest', 'message:u90']];
    expect(annotations(transcript())).toEqual(placement);
    await act(async () => { expect(await server.client.navigateMessage('A', 'u1')).toBe(true); });
    await act(async () => server.client.returnToLatest('A'));
    expect(screen.getByText('Ask u90')).toBeTruthy();
    expect(annotations(transcript())).toEqual(placement);
    expect(server.requests.some(row => row.request.method === 'thread/resume')).toBe(false);
  });

  it('R12: a cold snapshot reproduces the identity, placement and order that live folding produced', async () => {
    await mount(withTranscript([], []));
    await act(() => server.update('A', withTranscript(CONVERSATION(), [statuses[0]])));
    await act(() => server.update('A', full()));
    const live = annotations(transcript());
    expect(live).toEqual([['s1', 'message:u1'], ['s2', 'message:t1']]);
    expect(screen.getByRole('region', { name: 'To-dos' }).textContent).toContain('1 in progress');
    cleanup(); await server.client.disconnect();

    await mount(full());
    expect(annotations(transcript())).toEqual(live);
    expect(screen.getByRole('region', { name: 'To-dos' }).textContent).toContain('1 in progress');
  });

  it('R05: repeated events and snapshot replacement never duplicate a composition', async () => {
    await mount(full());
    const before = annotations(transcript());
    await act(() => server.update('A', full()));
    await act(() => server.update('A', { ...full(), statuses: [...statuses, statuses[0]] }));
    expect(annotations(transcript())).toEqual(before);
    expect(transcript().querySelectorAll('[data-agent-status="s1"]')).toHaveLength(1);
  });

  it('R04: paging manufactures no extra retention; the window stays the runtime\'s', async () => {
    const page = CONVERSATION();
    await mount({ ...snapshot(), statuses: [status('old', fresh('u0')), ...statuses], transcript: { entries: page, next_cursor: '0' } }, true);
    expect(annotations(transcript())).toEqual([['s1', 'message:u1'], ['s2', 'message:t1']]);
    server.held.add('session/history');
    const earlier = server.client.loadEarlier('A');
    const request = await server.waitForWindow(1);
    await act(async () => { server.socket.success(request, { type: 'session_history', conversation_id: 'conversation-A', window: readingWindow({ entries: [user('u0', '0')] }) }); await earlier; });
    expect(annotations(transcript())).toEqual([['old', 'message:u0'], ['s1', 'message:u1'], ['s2', 'message:t1']]);
    expect(server.client.getSnapshot().views.A.snapshot?.statuses).toHaveLength(3);
  });

});

it('background Agent Status translates every lifecycle label while preserving exact native Tool identity', () => {
  const tool = 'native.Tool /路径  exact';
  const labels = {
    starting: ['starting', '启动中'], running: ['running', '运行中'], cancelling: ['cancelling', '取消中'],
    publishing_terminal: ['publishing terminal', '发布结束状态中'], succeeded: ['succeeded', '成功'],
    failed: ['failed', '失败'], denied: ['denied', '已拒绝'], cancelled: ['cancelled', '已取消'],
    timed_out: ['timed out', '已超时'], outcome_unknown: ['outcome unknown', '结果未知'],
  } as const;
  for (const state of Object.keys(labels) as (keyof typeof labels)[]) {
    const composition = status('status-native', fresh('u1'), [{ type: 'background_executions', evidence: { jobs: [], delegates: [] }, executions: [{ job_id: 'e-native', tool_name: tool, state }], omitted_count: 0 }]);
    const before = structuredClone(composition);
    for (const [index, locale] of (['en', 'zh'] as const).entries()) {
      expect(agentStatusFacets(translator(locale), composition.sections)[0].values).toEqual([`${tool} · ${labels[state][index]}`]);
    }
    expect(composition).toEqual(before);
  }
});

it('T14 giant status and inbound identities fold and place by their exact native locators', () => {
  const one: AgentStatusView = { ...status('unused', {}), status_message_id: null,
    source_locator: {type:'by_ledger_position',position:41},
    opportunities: {fresh_inbound:{target_message_id:null,target_locator:{type:'by_ledger_position',position:12},transcript_anchor:'1'},post_tool_batch:{transcript_anchor:'3'}} };
  const two: AgentStatusView = { ...one, source_locator:{type:'by_ledger_position',position:42} };
  expect(agentStatusAnchor(one)).toEqual({kind:'transcript_position',cursor:'1'});
  expect(statusIdentity(one)).not.toEqual(statusIdentity(two));
  const placement = agentStatusPlacement([one, one, two]);
  expect(statusesAt(placement,{cursor:'1'})).toEqual([one,two]);
  expect(statusesAt(placement,{cursor:'3'})).toEqual([]);
  const initial = checkpointSnapshot(checkpoint({...snapshot(),statuses:[one]}));
  const current = checkpointSnapshot(checkpoint({...snapshot(),statuses:[two]}, '37'));
  expect(current.statuses).toEqual([two]);
  expect(initial.statuses).toEqual([one]);
});

it('Goal status is model context, with no raw JSON or empty Current context disclosure in chat', () => {
 const goal: MessageBlock = { role: 'user', id: 'goal-status', source: 'runtime', kind: { context: { goal_status: {
   reference: { id: 'goal-1', revision: '1' }, objective: 'Finish a novel outline', phase: 'active', activation: 'armed', blocked_reason: null,
   autonomous_round_budget: 10, autonomous_rounds_consumed: 0, origin: { kind: 'runtime_control' }, last_round_message_id: null,
 } } }, content: [{ type: 'text', text: 'Current Goal observation. Model-only Goal JSON' }] };
 expect(isRuntimeStatusContext({ role: 'user', kind: 'context/goal_status' })).toBe(true);
 expect(isRuntimeStatusContext({ role: 'user', kind: 'message' })).toBe(false);
 const state = withTranscript(CONVERSATION(), []);
 const ui = render(<AgentTranscript snapshot={{ ...state, messages: [goal, { ...goal, id: 'goal-status-again' }] }}/>);
 expect(ui.container.textContent).not.toContain('Current Goal observation');
 expect(screen.queryByText('Current context')).toBeNull();
 ui.rerender(<AgentTranscript snapshot={{ ...state, messages: [goal], transcript: { entries: [...CONVERSATION(), { cursor: '4', item: { type: 'message', message: goal } }] } }}/>);
 expect(ui.container.textContent).not.toContain('Model-only Goal JSON');
 expect(screen.queryByText('Current context')).toBeNull();
});

it('shows coalesced evidence at capture time and distinguishes a waiting child from an active one', () => {
  const composition = status('work', fresh('u1'), [{
    type: 'background_executions', omitted_count: 0,
    executions: [{ job_id: 'private', tool_name: 'bash', state: 'running' }],
    evidence: {
      jobs: [{
        job_id: '101', repeat: 0, observed_at: '2026-09-14T10:42:30Z',
        reasons: ['long_running', 'quiet', 'unchanged_progress'],
        activity: {
          started_at: '2026-09-14T10:30:00Z', last_output_at: '2026-09-14T10:37:00Z',
          last_progress_at: '2026-09-14T10:34:00Z', continuous_output: true, waiting: false, service: false,
        },
      }],
      delegates: [
        { subagent_id: 's1', agent_id: '1', agent: 'Research' },
        { subagent_id: 's2', agent_id: '2', agent: 'Code', task_name: 'Build', waiting_for: 'questionnaire' },
      ],
    },
  }]);
  expect(agentStatusFacets(translator('en'), composition.sections)[0].values).toEqual([
    'Agent 2 · waiting for input · Build',
    '#101 · bash · running · 12 min elapsed · no output for 5 min · measured progress unchanged for 8 min',
    'Agent 1 · active · Research',
  ]);
  expect(agentStatusFacets(translator('zh'), composition.sections)[0].values).toEqual([
    '智能体 2 · 等待输入 · Build',
    '#101 · bash · 运行中 · 已运行 12 分钟 · 已有 5 分钟无输出 · 实测进度已有 8 分钟未变化',
    '智能体 1 · 活跃 · Research',
  ]);
});

it('links all seven recorded quiet jobs', async () => {
  const ids = Array.from({length:7}, (_,i)=>String(101+i));
  const composition = status('work', fresh('u1'), [{
    type:'background_executions', omitted_count:0,
    executions:ids.map(id=>({job_id:'private-'+id,tool_name:'bash',state:'running'})),
    evidence:{ delegates:[], jobs:ids.map(job_id=>({job_id,repeat:0,observed_at:'2026-09-14T10:42:30Z',reasons:['quiet'],activity:{
      started_at:'2026-09-14T10:34:00Z',last_output_at:'2026-09-14T10:35:00Z',continuous_output:true,waiting:false,service:false,
    }}))}
  }]);
  composition.rendered = ids.map(id=>'#'+id+' quiet').join('\n');
  server = new Server();
  await server.attached('A');
  render(<JournalSourceProvider source={{client:server.client,owned:()=>true,cut:()=>undefined,target:server.target('A')}}><AgentTranscript snapshot={withTranscript(CONVERSATION(),[composition])}/></JournalSourceProvider>);
  const note = screen.getByRole('note');
  fireEvent.click(within(note).getByRole('button'));
  expect(note.querySelectorAll('[data-status-section] button')).toHaveLength(7);
});
it('groups delegate-only restoration with compaction when time is disabled', () => {
 const restored=status('restore-delegate',batch('3'),[{type:'background_executions',executions:[],omitted_count:0,evidence:{jobs:[],delegates:[{agent_id:'1',subagent_id:'s1',agent:'Research',waiting_for:'approval'}]}}]);
 const placed=agentStatusPlacement([restored],[{head:{activation_id:'1',transcript_anchor:'3'}}],CONVERSATION());
 expect(placed.byCompaction.get('1')?.map(row=>row.status.status_message_id)).toEqual(['restore-delegate']);
});
