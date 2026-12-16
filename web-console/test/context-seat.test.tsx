// @vitest-environment jsdom
import { compactReceipt } from './fixture';
import { afterEach, beforeEach, expect, it } from 'vitest';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { ContextSeat, projectCompactionSeat } from '../src/app/agent/ContextSeat';
import { Server, snapshot, projectionHead } from './fixture';
import type { CompactionOperationPhase, RuntimeClientContextView, RuntimeClientCompactionOperation } from '../../protocol/app-server/v94';
let server: Server;
beforeEach(async () => { server = new Server(); await server.attached('A'); });
afterEach(() => { cleanup(); server.client.disconnect(); });
const base = { compaction_count: 0, compaction_in_progress: false };
async function observe(context: RuntimeClientContextView) {
  await act(() => server.update('A', { ...snapshot(), context }));
}
function compact() { act(() => { expect(server.client.compact('A')).toBe(true); }); }
const count = () => server.requests.filter(item => item.request.method === 'context/compact').length;
const operation = (phase: CompactionOperationPhase, live = true): RuntimeClientCompactionOperation => ({
  live, status: { operation_id: 'background-operation', admission_generation: '1',
    triggering_attempt_id: 'ended-attempt', waiting_attempt_id: null,
    phase, accepted_fragments: 2, diagnostic: null },
});

it('keeps a background summary quiet at the frontier until it commits', async () => {
  const view = render(<ContextSeat client={server.client} sessionId="A"/>);
  await observe({ ...base, compaction_operations: [operation('generating')] });
  expect(view.container.querySelectorAll('[data-compaction-operation]')).toHaveLength(1);
  expect(view.container.querySelector('[data-compaction-periphery]')).toBeTruthy();
  expect(screen.getByRole('status').textContent).toContain('Summarizing previous context');
  // A quiet indicator, never a disclosure card in the chat reading flow.
  expect(view.container.querySelector('[data-compaction-marker]')).toBeNull();
  expect(view.container.querySelector('button')).toBeNull();
  await observe({ ...base, compaction_operations: [operation('ready')] });
  // Ready is scheduler bookkeeping, never Chat copy or a seat.
  expect(view.container.innerHTML).toBe('');
  await observe({ ...base, projection_head: projectionHead(), compaction_operations: [operation('committed', false)] });
  expect(view.container.innerHTML).toBe('');
  expect(count()).toBe(0);
});

it('never renders scheduler bookkeeping phases as Chat copy', async () => {
  const view = render(<ContextSeat client={server.client} sessionId="A"/>);
  for (const phase of ['ready', 'cancelled', 'superseded', 'no_effect'] as const) {
    await observe({ ...base, compaction_operations: [operation(phase, false)] });
    expect(view.container.innerHTML).toBe('');
  }
});

it('keeps a non-blocking proactive operation out of the reading flow', async () => {
  const view = render(<ContextSeat client={server.client} sessionId="A"/>);
  await observe({ ...base, compaction_in_progress: true, compaction_operations: [operation('generating')],
    compaction_progress: { operation_id: 'background-operation', mode: 'proactive', accepted_fragments: 1, source_manifest: null, generation: null } });
  expect(view.container.querySelector('[data-compaction-foreground]')).toBeNull();
  expect(view.container.querySelector('[data-compaction-periphery]')).toBeTruthy();
  expect(view.container.querySelectorAll('[data-compaction-operation]')).toHaveLength(1);
  expect(view.container.querySelector('button')).toBeNull();
});

it.each(['blocking', 'overflow'] as const)('a %s operation blocking the main request sits in the center', async mode => {
  const view = render(<ContextSeat client={server.client} sessionId="A"/>);
  await observe({ ...base, compaction_in_progress: true, compaction_operations: [operation('foreground_waiting')],
    compaction_progress: { operation_id: 'background-operation', mode, accepted_fragments: 1, source_manifest: null, generation: null } });
  expect(view.container.querySelector('[data-compaction-foreground]')?.getAttribute('data-compaction-operation')).toBe('background-operation');
  expect(view.container.querySelector('[data-shimmer]')).toBeTruthy();
});

it('projects each native fact to exactly one seat', () => {
  const op = { live: true, status: { operation_id: 'op', admission_generation: '1', phase: 'generating' as const, accepted_fragments: 0, diagnostic: null } };
  const progress = { operation_id: 'op', mode: 'proactive' as const, accepted_fragments: 0, source_manifest: null, generation: null };
  const seat = (context: RuntimeClientContextView) => projectCompactionSeat(context, undefined, undefined).map(node => node.placement);
  expect(seat({ ...base, compaction_operations: [op] })).toEqual(['periphery']);
  expect(seat({ ...base, compaction_in_progress: true, compaction_operations: [op], compaction_progress: progress })).toEqual(['periphery']);
  expect(seat({ ...base, compaction_in_progress: true, compaction_operations: [op], compaction_progress: { ...progress, mode: 'blocking' } })).toEqual(['center']);
  expect(seat({ ...base, compaction_operations: [{ ...op, status: { ...op.status, phase: 'failed', diagnostic: 'x' } }] })).toEqual(['center']);
  expect(seat({ ...base, compaction_operations: [{ ...op, status: { ...op.status, phase: 'ready' } }] })).toEqual([]);
  expect(seat({ ...base, compaction_in_progress: true })).toEqual(['center']);
  expect(projectCompactionSeat({ ...base, compaction_count: 1, projection_head: projectionHead() }, undefined, undefined)).toEqual([]);
});

it('shows each competing operation once and does not turn repeated chunk progress into Chat markers', async () => {
  const view = render(<ContextSeat client={server.client} sessionId="A"/>);
  const context = { ...base, compaction_in_progress: true, compaction_operations: [operation('retrying')],
    compaction_progress: { operation_id: 'foreground-operation', mode: 'overflow' as const, accepted_fragments: 3, source_manifest: null, generation: null } };
  await observe(context);
  expect(view.container.querySelectorAll('[data-compaction-operation]')).toHaveLength(2);
  expect(screen.getByRole('status').textContent).toContain('Context limit reached');
  await observe({ ...context, compaction_progress: { ...context.compaction_progress, accepted_fragments: 4 } });
  expect(view.container.querySelectorAll('[data-compaction-operation]')).toHaveLength(2);
  expect(view.container.querySelector('[data-compaction-marker]')).toBeNull();
  await observe({ ...context, compaction_progress: { ...context.compaction_progress, operation_id: 'background-operation' } });
  expect(view.container.querySelectorAll('[data-compaction-operation]')).toHaveLength(1);
});

it('does not animate cold historical work and shows its typed failure once', async () => {
  const view = render(<ContextSeat client={server.client} sessionId="A"/>);
  await observe({ ...base, compaction_operations: [operation('generating', false)] });
  expect(view.container.innerHTML).toBe('');
  expect(view.container.querySelector('[data-shimmer]')).toBeNull();
  const failed = operation('failed', false);
  failed.status.waiting_attempt_id = 'waiting-turn';
  failed.status.diagnostic = 'Exact independent failure';
  await observe({ ...base, compaction_operations: [failed] });
  expect(view.container.querySelectorAll('[data-compaction-operation]')).toHaveLength(1);
  expect(view.container.querySelectorAll('button')).toHaveLength(1);
  fireEvent.click(screen.getByRole('button', { name: 'Context summary · Context summary failed' }));
  expect(screen.getByRole('status').textContent).toContain('Exact independent failure');
  expect(view.container.querySelector('[data-compaction-marker]')).toBeNull();
});
it('keeps background-only failures in operation details while a foreground failure stays visible', async () => {
  const diagnostic = 'Summary generation failed';
  const background = operation('failed', false);
  background.status.diagnostic = diagnostic;
  const view = render(<ContextSeat client={server.client} sessionId="A"/>);
  await observe({ ...base, compaction_operations: [background], compaction_in_progress: true,
    compaction_progress: { operation_id: 'foreground-operation', mode: 'overflow', accepted_fragments: 0, source_manifest: null, generation: null } });
  expect(view.container.querySelector('[data-compaction-foreground]')?.getAttribute('data-compaction-operation')).toBe('foreground-operation');
  await observe({ ...base, compaction_operations: [background], compaction_error: diagnostic });
  expect(screen.queryByRole('button', { name: 'Context summary · Context summary failed' })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'compact · Compaction failed' }));
  expect(screen.getAllByText(diagnostic)).toHaveLength(1);
});

it('shows one running notice when native manual progress precedes the matching command receipt', async () => {
  server.held.add('context/compact');
  const { container } = render(<ContextSeat client={server.client} sessionId="A"/>);
  compact();
  await server.waitFor('context/compact', 1);
  await observe({ ...base, compaction_in_progress: true,
    compaction_progress: { operation_id: 'manual-operation', mode: 'manual', accepted_fragments: 0, source_manifest: null, generation: null },
    manual_compaction: { request_id: 'previous-command', released: true, skipped: true, cancelled: false, error: null } });
  expect(container.querySelectorAll('[data-state="running"]')).toHaveLength(1);
  expect(server.client.getSnapshot().views.A.compactionRequest?.status).toBe('submitting');
});

it.each([null, 'Exact pre-commit failure'])('exact native release frees only A while its RPC remains held: %s', async error => {
  server.held.add('context/compact');
  server.handlers.set('context/compact', () => (compactReceipt(base)));
  const view = render(<ContextSeat client={server.client} sessionId="A"/>);
  compact(); expect(server.client.compact('A')).toBe(false);
  const a = await server.waitFor('context/compact', 1);
  expect(screen.getByRole('status').textContent).toContain('Compacting context…');
  const requestId = server.client.getSnapshot().views.A.compactionRequest!.requestId;
  await observe({ ...base, compaction_in_progress: true, manual_compaction: { request_id: requestId, released: false, skipped: false, cancelled: false, error: null } });
  view.unmount(); render(<ContextSeat client={server.client} sessionId="A"/>);
  expect(screen.getByRole('status').textContent).toContain('Compacting');
  await observe({ ...base, compaction_count: 1, compaction_in_progress: true, manual_compaction: { request_id: requestId, released: false, skipped: false, cancelled: false, error: null } });
  expect(screen.getByRole('status').textContent).toBe('compactCompacting context…');
  expect(server.client.compact('A')).toBe(false);
  await observe({ ...base, compaction_count: 2, manual_compaction: { request_id: 'other-client', released: true, skipped: false, cancelled: false, error: null } });
  expect(server.client.compact('A')).toBe(false); // Neither idle nor unrelated release owns A.
  expect(count()).toBe(1);
  await observe({ ...base, compaction_count: error ? 0 : 1, manual_compaction: { request_id: requestId, released: true, skipped: false, cancelled: false, error } });
  if (error) fireEvent.click(screen.getByRole('button', { name: 'compact · Compaction failed' }));
  expect(screen.getByRole('status').textContent).toContain(error ?? 'Context compacted');
  compact(); const b = await server.waitFor('context/compact', 2);
  const current = server.client.getSnapshot().views.A.compactionRequest!;
  expect(current.requestId).not.toBe(requestId);
  expect(current.status).toBe('submitting');
  await act(async () => {
    if (error) server.socket.deliver({ jsonrpc: '2.0', id: a.id, error: { code: -32000, message: error } });
    else server.reply(a);
  });
  expect(server.client.getSnapshot().views.A.compactionRequest).toBe(current);
  expect(server.client.compact('A')).toBe(false); // A's transport settlement must not release B.
  expect(count()).toBe(2);
  await act(async () => server.reply(b));
});
it.each(['missing', 'other-client', 'matching', 'failed'] as const)('lost reply repairs only exact surviving correlation: %s', async evidence => {
  server.held.add('context/compact');
  render(<ContextSeat client={server.client} sessionId="A"/>); compact();
  await server.waitFor('context/compact', 1);
  const requestId = server.client.getSnapshot().views.A.compactionRequest!.requestId;
  await act(async () => { await server.client.disconnect(); });
  const context = { ...base, compaction_count: evidence === 'failed' ? 0 : 8, ...(evidence === 'missing' ? {} : { manual_compaction: { request_id: ['matching', 'failed'].includes(evidence) ? requestId : 'other-client', released: true, skipped: false, cancelled: false, error: evidence === 'failed' ? 'Exact native failure' : null } }) };
  server.snapshots.set('A', { ...snapshot(), context });
  await act(async () => { await server.connect(); await server.client.waitForAttachment('A', () => true); });
  if (evidence === 'other-client') {
    await observe({ ...context, compaction_in_progress: true, manual_compaction: { request_id: 'other-client', released: false, skipped: false, cancelled: false, error: null } });
    expect(screen.getByRole('status').textContent).toContain('Compacting context');
    expect(screen.getByRole('status').textContent).toContain('not yet confirmed');
    await observe(context);
  }
  expect(count()).toBe(1);
  expect(server.client.getSnapshot().uncertain.some(item => item.method === 'context/compact')).toBe(!['matching', 'failed'].includes(evidence));
  if (evidence === 'failed') fireEvent.click(screen.getByRole('button', { name: 'compact · Compaction failed' }));
  expect(screen.getByRole('status').textContent).toContain(evidence === 'matching' ? 'Context compacted' : evidence === 'failed' ? 'Exact native failure' : 'not yet confirmed');
});
it('a skipped receipt releases the gesture without inventing a checkpoint', async () => {
  server.held.add('context/compact');
  server.handlers.set('context/compact', () => ({ type: 'context_compaction_skipped' }));
  render(<ContextSeat client={server.client} sessionId="A"/>);
  compact(); const pending = await server.waitFor('context/compact', 1);
  await act(async () => server.reply(pending));
  expect(server.client.getSnapshot().views.A.compactionRequest).toMatchObject({ status: 'skipped' });
  expect(server.client.getSnapshot().views.A.compactionRequest?.receipt).toBeUndefined();
  compact(); await server.waitFor('context/compact', 2);
});
it.each(['skipped', 'cancelled'] as const)('exact native %s release repairs a lost reply', async outcome => {
  server.held.add('context/compact');
  compact(); await server.waitFor('context/compact', 1);
  const requestId = server.client.getSnapshot().views.A.compactionRequest!.requestId;
  await act(async () => { await server.client.disconnect(); });
  server.snapshots.set('A', { ...snapshot(), context: { ...base, manual_compaction: {
    request_id: requestId, released: true, skipped: outcome === 'skipped', cancelled: outcome === 'cancelled', error: null,
  } } });
  await act(async () => { await server.connect(); await server.client.waitForAttachment('A', () => true); });
  expect(server.client.getSnapshot().views.A.compactionRequest?.status).toBe(outcome);
  expect(server.client.getSnapshot().uncertain.some(item => item.method === 'context/compact')).toBe(false);
  compact(); await server.waitFor('context/compact', 2);
});
it('observes native operations and preserves the exact pre-commit diagnostic', async () => {
  render(<ContextSeat client={server.client} sessionId="A"/>);
  await observe({ ...base, compaction_in_progress: true });
  expect(screen.getByRole('status').textContent).toBe('compactCompacting context…');
  await observe({ ...base, compaction_error: 'Summary provider rejected model fixture/exact' });
  fireEvent.click(screen.getByRole('button', { name: 'compact · Compaction failed' }));
  expect(screen.getByRole('status').textContent).toContain('Summary provider rejected model fixture/exact');
  expect(count()).toBe(0);
});

it('retires the old manual receipt when a new foreground operation starts', async () => {
  server.held.add('context/compact');
  render(<ContextSeat client={server.client} sessionId="A"/>);
  compact();
  const pending = await server.waitFor('context/compact', 1);
  await act(async () => server.socket.deliver({ jsonrpc: '2.0', id: pending.id, error: { code: -32000, message: 'manual failure' } }));
  const request = server.client.getSnapshot().views.A.compactionRequest!;
  expect(request.status).toBe('failed');
  await observe({ ...base, compaction_in_progress: true, compaction_progress: { operation_id: 'other-operation', mode: 'overflow', accepted_fragments: 1, source_manifest: null, generation: null } });
  expect(server.client.getSnapshot().views.A.compactionRequest).toBeUndefined();
  expect(screen.getByRole('status').textContent).toContain('Context limit reached');
  expect(screen.getByRole('status').textContent).not.toContain('manual failure');
  await observe({ ...base, compaction_error: 'new overflow failure', compaction_operations: [operation('committed', false)] });
  fireEvent.click(screen.getByRole('button', { name: 'compact · Compaction failed' }));
  expect(screen.getByRole('status').textContent).toContain('new overflow failure');
  await observe({ ...base, compaction_count: 1, latest_compaction: { operation_id: 'other-operation', generation: '1', checkpoint_id: 'other-checkpoint', activation_id: '1', tokens_before: { input_tokens: '100', source: 'provider_reported' }, estimated_tokens_after: '20' } });
  expect(server.client.getSnapshot().views.A.compactionRequest).toBeUndefined();
  expect(screen.getByRole('status').textContent).toContain('Context compacted');
  expect(screen.getByRole('status').textContent).not.toContain('manual failure');
});
it.each([undefined, { estimated: false, model_deferred:false, model_source:null, input_tokens: '25', context_window_tokens: '100', model: 'frozen/model', breakdown: { system_tokens: '5', tool_tokens: '10', message_tokens: '10' } }])('an idle seat renders nothing and never discloses request occupancy: %j', async occupancy => {
  const view = render(<ContextSeat client={server.client} sessionId="A"/>);
  await observe({ ...base, occupancy: occupancy });
  expect(view.container.innerHTML).toBe('');
  await observe({ ...base, compaction_in_progress: true, occupancy: occupancy });
  expect(screen.getByRole('status').textContent).toBe('compactCompacting context…');
  expect(view.container.querySelector('meter')).toBeNull();
  expect(view.container.textContent).not.toMatch(/Last request context|frozen\/model/);
  await observe({ ...base, occupancy: occupancy });
  expect(view.container.innerHTML).toBe('');
});

it('a replacement attachment rejects the held old response', async () => {
  server.held.add('context/compact');
  server.handlers.set('context/compact', () => (compactReceipt(base)));
  compact(); const pending = await server.waitFor('context/compact', 1);
  const old = server.client.target('A');
  await server.client.release('A'); await server.client.attach('A');
  expect(server.client.target('A').attachment_id).not.toBe(old.attachment_id);
  expect(server.client.getSnapshot().views.A.compactionRequest).toBeUndefined();
  compact(); const newer = await server.waitFor('context/compact', 2);
  const newerId = server.client.getSnapshot().views.A.compactionRequest!.requestId;
  server.reply(pending); await Promise.resolve();
  expect(server.client.getSnapshot().views.A.compactionRequest?.requestId).toBe(newerId);
  const current = server.client.getSnapshot();
  server.socket.deliver({ jsonrpc: '2.0', method: 'session/event', params: { target: old, cursor: String(server.cursor + 1n), event: { type: 'context_compaction_failed', error: 'obsolete attachment', context: { ...base, compaction_error: 'obsolete attachment' } } } });
  expect(server.client.getSnapshot()).toBe(current);
  expect(server.client.getSnapshot().views.A.compactionRequest?.status).toBe('submitting');
  await act(async () => server.reply(newer));
  expect(server.client.getSnapshot().views.A.compactionRequest?.status).toBe('succeeded');
});
it.each(['conversation', 'incarnation', 'authority'] as const)('reconnect retires obsolete %s evidence and rejects the old socket', async replacement => {
  server.held.add('context/compact');
  server.handlers.set('context/compact', () => (compactReceipt(base)));
  compact(); const pending = await server.waitFor('context/compact', 1);
  const response = server.commit(pending), oldSocket = server.socket;
  await server.client.disconnect();
  if (replacement === 'conversation') {
    // A Node's Conversation is immutable: replacing the observation requires an explicit new Node.
    server.nodeSnapshots.set('replacement-node', { ...snapshot(), conversation_id: 'replacement' });
    await server.client.release('A');
  }
  if (replacement === 'incarnation') server.loaded.delete('A');
  if (replacement === 'authority') server.authorityId = 'replacement-server';
  await server.connect();
  if (replacement === 'incarnation') await server.client.waitForAttachment('A', () => true);
  if (replacement === 'conversation') {
    await server.client.attach('A');
    await server.client.switchNode('A', 'replacement-node');
    await server.client.attach('A', 'replacement-node');
  }
  expect(server.client.getSnapshot().views.A?.compactionRequest).toBeUndefined();
  const current = server.client.getSnapshot(); oldSocket.deliver(response);
  oldSocket.deliver({ jsonrpc: '2.0', method: 'session/event', params: { target: pending.method === 'context/compact' ? pending.params.target : server.client.target('A'), cursor: String(server.cursor + 1n), event: { type: 'context_compaction_failed', error: 'obsolete poison', context: { ...base, compaction_error: 'obsolete poison' } } } });
  expect(server.client.getSnapshot()).toBe(current);
});
it('confirmed commit survives a failed explicit refresh', async () => {
  server.handlers.set('context/compact', () => (compactReceipt(base)));
  server.held.add('context/compact');
  server.held.add('session/checkpoint');
  compact(); const pending = await server.waitFor('context/compact', 1);
  await act(async () => server.reply(pending));
  expect(server.client.getSnapshot().views.A.compactionRequest?.status).toBe('succeeded');
  expect(server.requests.filter(row => row.request.method === 'session/checkpoint')).toHaveLength(1);
  const repairing = server.client.refresh('A').catch(() => {});
  await server.waitFor('session/checkpoint', 2);
  await server.client.disconnect();
  await repairing;
  expect(server.client.getSnapshot().views.A.compactionRequest?.status).toBe('succeeded');
});

it('real acknowledgement releases its gesture while explicit checkpoint repair fences observation-dependent controls', async () => {
  server.handlers.set('context/compact', () => (compactReceipt(base)));
  server.held.add('context/compact');
  server.held.add('session/checkpoint');
  compact(); const pending = await server.waitFor('context/compact', 1);
  await act(async () => server.reply(pending));
  const a = server.client.getSnapshot().views.A.compactionRequest!;
  expect(a.status).toBe('succeeded');
  expect(server.requests.filter(row => row.request.method === 'session/checkpoint')).toHaveLength(1);
  const repairing = server.client.refresh('A');
  const repair = await server.waitFor('session/checkpoint', 2);
  expect(server.client.getSnapshot().views.A.observationState).toBe('checkpointLoading');
  expect(() => server.client.target('A')).toThrow('not authoritatively attached');
  expect(count()).toBe(1);
  await act(async () => { server.reply(repair); await repairing; });
  expect(server.client.getSnapshot().views.A.observationState).toBe('following');
  server.held.add('context/compact');
  compact(); await server.waitFor('context/compact', 2);
  const b = server.client.getSnapshot().views.A.compactionRequest!;
  expect(b.requestId).not.toBe(a.requestId);
  expect(b.status).toBe('submitting');
  expect(server.client.compact('A')).toBe(false);
  expect(count()).toBe(2);
});

it('a committed checkpoint leaves the live status seat, including after remount', async () => {
  server.held.add('context/compact');
  const view = render(<ContextSeat client={server.client} sessionId="A"/>);
  compact(); await server.waitFor('context/compact', 1);
  const requestId = server.client.getSnapshot().views.A.compactionRequest!.requestId;
  await observe({ ...base, compaction_count: 1,
    manual_compaction: { request_id: requestId, released: true, skipped: false, cancelled: false, error: null },
    projection_head: { ...projectionHead(), checkpoint_id: 'checkpoint-outside-window', activation_id: '4' },
    latest_compaction: { operation_id: 'manual-compaction-operation-1', generation: '1', checkpoint_id: 'checkpoint-outside-window', activation_id: '4',
      tokens_before: { input_tokens: '100', source: 'provider_reported' }, estimated_tokens_after: '20' },
  });
  expect(server.client.getSnapshot().views.A.compactionRequest?.status).toBe('succeeded');
  expect(view.container.innerHTML).toBe('');
  // A new mounting (as after navigating back to this conversation) cannot
  // turn the immutable historical checkpoint into a composer status again.
  view.unmount();
  const again = render(<ContextSeat client={server.client} sessionId="A"/>);
  expect(again.container.innerHTML).toBe('');
});
