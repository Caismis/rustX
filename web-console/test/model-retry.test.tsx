import { act, cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { AbortedDraftProvenance, ModelRetryChain, ModelRetryEntry, TurnProcessView } from '../../protocol/app-server/v100';
import { AgentTranscript } from '../src/app/agent/AgentTranscript';
import { useModelRetryFeedback } from '../src/app/agent/ModelRetry';
import { modelRecovery, modelStepKey, retryMessageId, stoppedTurn } from '../src/bindings/model-retry';
import { observeRetrySchedules, retryDeadline } from '../src/client/model-retry-timing';
import { localeController } from '../src/locale/controller';
import { Server, snapshot } from './fixture';

const step = { conversation_id: 'conversation-A', attempt_id: 'attempt-a', step_id: '1' };
const failure: ModelRetryEntry = {
  failed_request_id: 'request:9:attempt-a:1:1:0', failure_kind: 'rate_limit', failure_message: 'Fixture rate limit.',
  scheduled_at: '2000-01-01T00:00:00Z', scheduled_sequence: '1', retry_delay_ms: '6000', retry_index: 1, retry_max: 3,
  recovery: 'transient_backoff', state: 'scheduled',
};
const retryRequest = 'request:9:attempt-a:1:1:1';
const retryMessage = 'attempt-a-agent-1-retry-1';
const chain = (entries = [failure]): ModelRetryChain => ({ step, entries });
const retryPage = (entries: ModelRetryEntry[]) => ({ entries: [], model_recovery: { drafts: [], chains: [chain(entries)] } });

function RetryFeedback({ entries, attached = true }: { entries: ModelRetryEntry[]; attached?: boolean }) {
  const { messages, attempts } = useModelRetryFeedback(new Map([[modelStepKey(step), chain(entries)]]), new Set([retryMessage]), attached);
  return <><div>{[...attempts.values()]}</div><div>{[...messages.values()]}</div></>;
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  localeController.setLocale('en');
});

it('merges exact draft cursors and logical steps and uses the physical request ordinal', () => {
  const draft = { cursor: '2', step, request_id: failure.failed_request_id };
  const previous = { model_recovery: { drafts: [draft], chains: [chain()] } };
  const latest = { model_recovery: { drafts: [{ ...draft, provenance: 'superseded' as const }], chains: [chain([{ ...failure, state: 'started' }])] } };
  const recovery = modelRecovery(previous, latest);
  expect(recovery.drafts.get('2')?.provenance).toBe('superseded');
  expect([...recovery.chains.values()]).toEqual(latest.model_recovery.chains);
  expect(retryMessageId(step, retryRequest)).toBe(retryMessage);
  expect(retryMessageId(step, 'request:9:attempt-a:1:2:1')).toBeUndefined();
});

it.each(['en', 'zh'] as const)('shows non-numeric waiting on initial attach and remount in %s', locale => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  localeController.setLocale(locale);
  const entry = { ...failure, retry_delay_ms: '60000' };
  const expected = locale === 'en' ? 'Retrying soon (attempt 1/3)' : '即将重试（第 1/3 次）';
  const view = render(<RetryFeedback entries={[entry]}/>);
  expect(view.container.querySelector('summary')?.textContent).toBe(expected);
  expect(view.container.querySelector('[data-retry-countdown]')).toBeNull();
  act(() => vi.advanceTimersByTime(50_000));
  observeRetrySchedules(retryPage([entry]), retryPage([{ ...entry }]), performance.now(), 0n);
  view.unmount();
  const remount = render(<RetryFeedback entries={[{ ...entry }]}/>);
  expect(remount.container.querySelector('summary')?.textContent).toBe(expected);
  expect(remount.container.querySelector('[data-retry-countdown]')).toBeNull();
});

it.each(['en', 'zh'] as const)('keeps the live countdown across remount and disclosure through start and close in %s', locale => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  localeController.setLocale(locale);
  const entry = { ...failure, scheduled_sequence: locale === 'en' ? '2' : '3' };
  observeRetrySchedules({ entries: [] }, retryPage([entry]), performance.now(), 0n);
  const initial = render(<RetryFeedback entries={[entry]}/>);
  expect(initial.container.querySelector('[data-retry-countdown]')?.textContent).toBe(locale === 'en' ? 'Retrying in 6s (attempt 1/3)' : '6 秒后重试（第 1/3 次）');
  initial.unmount();
  act(() => vi.advanceTimersByTime(2_000));
  const view = render(<RetryFeedback entries={[{ ...entry }]}/>);
  const countdown = () => view.container.querySelector('[data-retry-countdown]')?.textContent;
  expect(countdown()).toBe(locale === 'en' ? 'Retrying in 4s (attempt 1/3)' : '4 秒后重试（第 1/3 次）');
  const details = view.container.querySelector('details')!;
  details.open = true;
  fireEvent(details, new Event('toggle'));
  expect(details.textContent).toContain('6000');
  expect(details.textContent).toContain('rate_limit');
  expect(details.textContent).toContain('Fixture rate limit.');
  const started: ModelRetryEntry = { ...entry, state: 'started', started_request_id: retryRequest };
  view.rerender(<RetryFeedback entries={[started]}/>);
  expect(countdown()).toBeUndefined();
  expect(view.container.querySelector('details')?.open).toBe(true);
  view.rerender(<RetryFeedback entries={[{ ...started, state: 'closed' }]}/>);
  expect(countdown()).toBeUndefined();
  expect(view.container.querySelector('[data-active]')).toBeNull();
  expect(view.container.querySelector('details')?.open).toBe(true);
});

it('anchors schedules only beyond the subscription Journal frontier', async () => {
  const server = new Server();
  server.held.add('session/subscribe');
  const attaching = server.attached('A');
  const replay = { ...failure, scheduled_sequence: '10' };
  const live: ModelRetryEntry = { ...replay, failed_request_id: retryRequest, scheduled_sequence: '11' };
  try {
    const receipt = await server.waitFor('session/subscribe', 1);
    if (receipt.method !== 'session/subscribe') throw new Error('Expected subscription request');
    const { target, after_cursor } = receipt.params;
    const replayCursor = String(BigInt(after_cursor) + 1n);
    const liveCursor = String(BigInt(replayCursor) + 1n);
    server.socket.success(receipt, { type: 'subscribed', after_cursor, journal_through: '10' });
    await attaching;
    const deliver = (cursor: string, entries: ModelRetryEntry[]) => server.socket.deliver({
      jsonrpc: '2.0', method: 'session/event', params: { target, cursor, event: {
        type: 'read_domains_updated', transcript: retryPage(entries),
      } },
    });
    deliver(replayCursor, [replay]);
    expect(server.client.getSnapshot().views.A.snapshot?.transcript.model_recovery?.chains[0].entries).toEqual([replay]);
    expect(retryDeadline(step, replay)).toBeUndefined();
    deliver(liveCursor, [{ ...replay, state: 'closed', started_request_id: retryRequest }, live]);
    expect(retryDeadline(step, live)).toBeGreaterThan(performance.now());
  } finally {
    server.client.disconnect();
  }
});

it('stops ticking when detached and retains details for every recovery mode', () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  const entries: ModelRetryEntry[] = [
    { ...failure, state: 'closed' },
    { ...failure, failed_request_id: retryRequest, scheduled_sequence: '4', state: 'closed', recovery: 'context_overflow_compact', failure_kind: 'context_window_exceeded' },
    { ...failure, failed_request_id: 'request:9:attempt-a:1:1:2', scheduled_sequence: '5', recovery: 'corrective_generation' },
  ];
  observeRetrySchedules(retryPage(entries.slice(0, -1)), retryPage(entries), performance.now(), 0n);
  const view = render(<RetryFeedback entries={entries}/>);
  expect(view.container.querySelector('[data-retry-countdown]')).toBeTruthy();
  view.rerender(<RetryFeedback entries={entries} attached={false}/>);
  act(() => vi.advanceTimersByTime(1_000));
  expect(view.container.querySelector('[data-retry-countdown]')).toBeNull();
  expect([...view.container.querySelectorAll('li')].map(row => row.firstChild?.textContent)).toEqual([
    'Attempt 1/3 · Transient failure', 'Attempt 1/3 · Context compaction', 'Attempt 1/3 · Corrective generation',
  ]);
});

it.each<[AbortedDraftProvenance, boolean, boolean]>([
  ['superseded', false, false], ['failed', true, false], ['user_cancelled', true, true],
  ['interrupted', true, true], ['cancelled', true, false],
])('renders an aborted draft according to %s provenance', (provenance, visible, stopped) => {
  const state = snapshot();
  const message = { role: 'assistant' as const, id: 'draft', aborted: true, content: [{ type: 'text' as const, text: 'Retained draft' }] };
  state.messages = [message];
  state.transcript = {
    entries: [{ cursor: '2', item: { type: 'message', message } }],
    model_recovery: { drafts: [{ cursor: '2', step, request_id: failure.failed_request_id, provenance }], chains: [] },
  };
  const view = render(<AgentTranscript snapshot={state}/>);
  expect(!!view.queryByText('Retained draft')).toBe(visible);
  expect(!!view.container.querySelector('[data-assistant-stopped]')).toBe(stopped);
});

it('reuses the streamed reply anchor for the retry notice and the recovered reply', () => {
  const state = snapshot();
  state.messages = [];
  state.transcript = { entries: [] };
  const attempt = { attempt_id: step.attempt_id, turn: 1, phase: { type: 'running' as const } };
  const draftId = 'attempt-a-agent-1';
  state.attempt = { ...attempt, in_flight: { message_id: draftId, request_id: failure.failed_request_id, blocks: [{ type: 'text', text: 'Initial partial', block_index: 0 }] } };
  const view = render(<AgentTranscript snapshot={state}/>);
  const anchor = (element: Element | null) => element?.closest('[data-chat-anchor-key]')?.getAttribute('data-chat-anchor-key');
  const initialAnchor = anchor(view.getByText('Initial partial'));
  expect(initialAnchor).toBe(`message:${draftId}`);

  const draft = { role: 'assistant' as const, id: draftId, aborted: true, content: [{ type: 'text' as const, text: 'Initial partial' }] };
  const recovery = { drafts: [{ cursor: '2', step, request_id: failure.failed_request_id, provenance: 'superseded' as const }], chains: [chain()] };
  const first = { cursor: '2', item: { type: 'message' as const, message: draft } };
  view.rerender(<AgentTranscript snapshot={{ ...state, attempt, messages: [draft], transcript: { entries: [first], model_recovery: recovery } }}/>);
  expect(view.queryByText('Initial partial')).toBeNull();
  expect(anchor(view.container.querySelector('[data-model-retry]'))).toBe(initialAnchor);

  const recovered = { role: 'assistant' as const, id: retryMessage, content: [{ type: 'text' as const, text: 'Recovered reply' }] };
  const running = { ...state, attempt, messages: [draft, recovered], transcript: {
    entries: [first, { cursor: '3', item: { type: 'message' as const, message: recovered } }],
    model_recovery: { ...recovery, chains: [chain([{ ...failure, state: 'closed', started_request_id: retryRequest }])] },
  } };
  view.rerender(<AgentTranscript snapshot={running}/>);
  expect(view.container.querySelector('[data-model-retry][data-active]')).toBeNull();
  expect(view.queryByText('Initial partial')).toBeNull();
  expect(anchor(view.getByText('Recovered reply'))).toBe(initialAnchor);
  expect(anchor(view.container.querySelector('[data-model-retry]'))).toBe(initialAnchor);
});

it('shows one terminal failure reason and code after exhausting retries', () => {
  const state = snapshot();
  const turn: TurnProcessView = {
    conversation_id: state.conversation_id, attempt_id: step.attempt_id, control_cursor: '2',
    outcome: 'failed', message_count: 0, tool_call_count: 0, final_message_id_deferred: false,
    failure: { type: 'model', kind: 'rate_limit', message: 'The provider is still rate limiting.' },
  };
  state.transcript = {
    entries: [{ cursor: '2', item: { type: 'attempt_terminal', turn }, turn_process: turn }],
    model_recovery: { drafts: [], chains: [chain([{ ...failure, state: 'closed', started_request_id: retryRequest }])] },
  };
  const view = render(<AgentTranscript snapshot={state}/>);
  const errors = view.container.querySelectorAll('[data-turn-error]');
  expect(errors).toHaveLength(1);
  expect(errors[0].textContent).toContain('The provider is still rate limiting.');
  expect(errors[0].querySelector('code')?.textContent).toBe('rate_limit');
  expect(view.container.querySelector('[data-assistant-stopped]')).toBeNull();
  expect(view.queryByText('Stopped')).toBeNull();
});

it('reserves Stopped for user cancellation and interruption', () => {
  expect(stoppedTurn('cancelled', 'user_requested')).toBe(true);
  expect(stoppedTurn('cancelled', 'runtime_shutdown')).toBe(true);
  expect(stoppedTurn('cancelled', 'parent_cancelled')).toBe(false);
  expect(stoppedTurn('cancelled', undefined)).toBe(false);
  expect(stoppedTurn('failed', undefined)).toBe(false);
  expect(stoppedTurn('failed', undefined, { type: 'runtime', error: { type: 'restart_interrupted', message: 'Interrupted by restart.' } })).toBe(true);
});
