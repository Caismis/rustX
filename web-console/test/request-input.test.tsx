import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { CheckpointPage, CheckpointReadCut, TraceRequestMessage } from '../../protocol/app-server/v107';
import { RequestInput } from '../src/app/trajectory/RequestInput';
import { Trajectory } from '../src/app/trajectory/Trajectory';
import { replaceTrace, type TraceFieldReader } from '../src/client/trace';
import { traceRecord } from './trace-fixture';

const cut: CheckpointReadCut = { conversation_id: 'conversation', revision: '6', through: '6', domain_revisions: {}, collection_cuts: {} };
const record = traceRecord(5);
function pageAt(owner: CheckpointReadCut, domain: string, offset: number): CheckpointPage {
  const message: TraceRequestMessage = { role: 'user', provenance: { type: 'request_only' }, message_id: 'repeated',
    request_occurrence: { request_id: 'request-5', item_index: offset }, compaction_summary: offset === 0,
    blocks: [{ type: 'text', text: { text: offset === 0 ? 'frozen summary' : 'same value', truncated: false } }], truncated: false };
  return { read_cut: owner, cursor: owner.revision, domain, total: '3', items: [{ identity: `messages.${offset}`, offset: String(offset), value: message, content: [], deferred: false }], next_offset: offset < 2 ? String(offset + 1) : null };
}
afterEach(cleanup);

it('opens hook decisions at the frozen request cut without fetching the handler output', async () => {
  const page = vi.fn<TraceFieldReader['page']>(async (owner, domain, offset) => {
    if (domain.endsWith('.messages')) return pageAt(owner, domain, offset);
    expect(owner).toEqual(cut);
    expect(domain).toBe('trace.records.5.detail.request.hook_context');
    const value = { run_id: 'lookup-7', rendered_bytes: 4000, tokens: '2501', reason: 'contribution_limit' };
    return { read_cut: owner, cursor: owner.revision, domain, total: '1', items: [{ identity: 'hook_context.0', offset: '0', value, content: [], deferred: false }] };
  });
  const reader = { page, value: vi.fn(), content: vi.fn() };
  render(<RequestInput record={record} cut={cut} reader={reader} retry={vi.fn()} />);
  fireEvent.click(screen.getByText('Hook context'));
  expect((await screen.findByText(/contribution_limit/)).textContent).toContain('lookup-7');
  expect(reader.value).not.toHaveBeenCalled();
});

it('shows runtime archive instructions separately from the original report in request input', async () => {
  const page: TraceFieldReader['page'] = async (owner, domain, offset) => {
    const result = pageAt(owner, domain, offset);
    const message: TraceRequestMessage = {
      role: 'user', provenance: { type: 'request_only' }, message_id: 'report',
      request_occurrence: { request_id: 'request-5', item_index: offset }, truncated: false,
      blocks: [{ type: 'text', text: { text: 'Child report', truncated: false } },
        { type: 'runtime_archive', text: { text: 'Read the archive', truncated: false } }],
    };
    result.items[0]!.value = message;
    return result;
  };
  const reader = { page, value: vi.fn(), content: vi.fn() };
  render(<RequestInput record={record} cut={cut} reader={reader} retry={vi.fn()} />);
  fireEvent.click(await screen.findByText(/Retained history/));
  expect(await screen.findByText('Child report')).toBeTruthy();
  expect(screen.getByText('Runtime archive instructions').nextElementSibling?.textContent).toBe('Read the archive');
});

it('pins pages to the opened request cut, retries only the missing range and preserves equal occurrences', async () => {
  let fail = true;
  const page = vi.fn<TraceFieldReader['page']>(async (owner, domain, offset, current) => {
    expect(current()).toBe(true);
    if (offset === 1 && fail) throw Error('missing page');
    return pageAt(owner, domain, offset);
  });
  const reader = { page, value: vi.fn(), content: vi.fn() };
  const props = { record: { ...record, request: { ...record.request!, input_relation: { action: 'independent', reason: 'unconfirmed' } as const } }, cut, reader, retry: vi.fn() };
  const view = render(<RequestInput {...props} />);
  expect(await screen.findByText('frozen summary')).toBeTruthy();
  fireEvent.click(screen.getByText('Load more'));
  expect(await screen.findByText('Some input is unavailable')).toBeTruthy();
  expect(screen.getByText('frozen summary')).toBeTruthy();
  fail = false;
  fireEvent.click(screen.getByRole('button', { name: /retry/i }));
  expect(await screen.findByText('same value')).toBeTruthy();
  view.rerender(<RequestInput {...props} cut={{ ...cut, revision: '9', through: '9' }} />);
  await act(async () => { fireEvent.click(screen.getByText('Load more')); });
  expect(screen.getAllByText('same value')).toHaveLength(2);
  expect([...view.container.querySelectorAll('[data-input-ordinal]')].map(el => el.getAttribute('data-input-ordinal'))).toEqual(['0','1','2']);
  expect(page.mock.calls.map(([owner, domain, offset]) => [owner.revision, domain, offset])).toEqual([0,1,1,2].map(offset => ['6','trace.records.5.detail.request.messages',offset]));
  expect(reader.value).not.toHaveBeenCalled();
});

it.each(['wrong occurrence', 'malformed block'])('keeps readable occurrences in a mixed page with a %s and opens only the selected deferred input', async corruption => {
  const request = { ...record.request!, input_relation: { action: 'independent', reason: 'unconfirmed' } as const };
  const message = (ordinal: number, text: string): TraceRequestMessage => ({
    role: 'assistant', provenance: { type: 'request_only' }, message_id: 'duplicate',
    request_occurrence: { request_id: 'request-5', item_index: ordinal },
    blocks: [{ type: 'text', text: { text, truncated: false } }], truncated: false,
  });
  const invalid = corruption === 'wrong occurrence' ? message(8, 'foreign occurrence')
    : { ...message(2, 'broken input'), blocks: [{ type: 'text', text: null }] };
  const rows = [message(0, 'repeated input'), undefined, invalid, message(3, 'repeated input')];
  const page = vi.fn<TraceFieldReader['page']>(async (owner, domain) => ({
    read_cut: owner, cursor: owner.revision, domain, total: '4',
    items: rows.map((value, i) => ({ identity: `messages.${i}`, offset: String(i), value, content: [], deferred: value === undefined })),
  }));
  const exact = message(1, 'full deferred text');
  exact.blocks.push({ type: 'refusal', text: { text: 'second block', truncated: false } });
  const value = vi.fn<TraceFieldReader['value']>(async (owner, field, offset) => {
    const body = JSON.stringify(exact);
    return { cut: owner, ...field, offset, readable_end: body.length, bytes_base64: btoa(body), representation: 'canonical_json_v1' };
  });
  value.mockRejectedValueOnce(Error('Frozen range unavailable'));
  const view = render(<RequestInput record={{ ...record, request }} cut={cut} reader={{ page, value, content: vi.fn() }} retry={vi.fn()} />);
  expect(await screen.findAllByText('repeated input')).toHaveLength(2);
  expect(screen.queryByText('foreign occurrence')).toBeNull();
  expect(screen.getByText('Some input is unavailable')).toBeTruthy();
  expect(value).not.toHaveBeenCalled();
  const open = screen.getByText('View content');
  fireEvent.click(open);
  fireEvent.click(await screen.findByRole('button', { name: /retry/i }));
  expect(await screen.findByText('second block')).toBeTruthy();
  const positions = [...view.container.querySelectorAll('section[data-input-ordinal]')];
  expect(positions.map(el => el.getAttribute('data-input-role') ?? el.querySelector('[data-input-role]')?.getAttribute('data-input-role'))).toEqual(['assistant', 'assistant', undefined, 'assistant']);
  expect(positions.map(el => el.getAttribute('data-input-ordinal'))).toEqual(['0', '1', '2', '3']);
  expect(positions[1]!.textContent).toMatch(/ASSISTANT.*full deferred text.*second block/s);
  expect(positions[2]!.textContent).toContain('Some input is unavailable');
  fireEvent.click(open);
  fireEvent.click(open);
  const range = [cut, { domain: 'trace.records.5.detail.request.messages', item_offset: 1, path: [] }, 0];
  expect(value.mock.calls.map(([owner, field, offset]) => [owner, field, offset])).toEqual([range, range]);
});

it('folds the full adopted prefix across pages and reads the fresh suffix without paging through history', async () => {
  const adoption = { checkpoint_id: 'checkpoint', summary_ordinal: 0 };
  const request = { ...record.request!, compaction_adoption: adoption, input_relation: { action: 'independent', reason: 'unconfirmed' } as const };
  const contents = ['frozen summary', 'old question', 'old call', 'old tool result', 'first fresh input', 'second fresh input'];
  const page = vi.fn<TraceFieldReader['page']>(async (owner, domain, offset) => {
    const items = contents.slice(offset, offset + 2).map((text, index) => {
      const ordinal = offset + index;
      const value: TraceRequestMessage = {
        role: ordinal === 2 ? 'assistant' : ordinal === 3 ? 'tool' : 'user',
        provenance: { type: 'request_only' }, compaction_summary: ordinal === 0,
        ...(ordinal === 0 ? { retained_count: 3 } : {}),
        request_occurrence: { request_id: 'request-5', item_index: ordinal },
        blocks: [{ type: 'text', text: { text, truncated: false } }], truncated: false,
      };
      return { identity: 'messages.' + ordinal, offset: String(ordinal), value, content: [], deferred: false };
    });
    return { read_cut: owner, domain, cursor: owner.revision, total: String(contents.length), items,
      next_offset: offset + 2 < contents.length ? String(offset + 2) : null };
  });
  const view = render(<RequestInput record={{ ...record, request }} cut={cut} reader={{ page, value: vi.fn(), content: vi.fn() }} retry={vi.fn()} />);
  expect(await screen.findByText('second fresh input')).toBeTruthy();
  const history = screen.getByText('Retained history · 3');
  expect(history.closest('details')!.open).toBe(false);
  expect(screen.queryByText('old question')).toBeNull();
  expect(view.container.textContent).toMatch(/frozen summary.*Retained history · 3.*first fresh input.*second fresh input/s);
  expect(page.mock.calls.map(call => call[2])).toEqual([0, 4]);
  fireEvent.click(history);
  expect(await screen.findByText('old question')).toBeTruthy();
  fireEvent.click(screen.getByText('Load more'));
  expect(await screen.findByText('old tool result')).toBeTruthy();
  expect(page.mock.calls.map(call => call[2])).toEqual([0, 4, 2]);
  expect([...view.container.querySelectorAll('[data-input-ordinal]')].map(el => el.getAttribute('data-input-ordinal'))).toEqual(['0','1','2','3','4','5']);
});

it.each(['append', 'reuse'] as const)('folds a %s prefix once across pages and leaves the summary visible', async action => {
  const input_relation = action === 'append' ? { action, start_ordinal: 2 } : { action };
  const request = { ...record.request!, input_relation };
  const page = vi.fn<TraceFieldReader['page']>(async (owner, domain, offset) => pageAt(owner, domain, offset));
  render(<RequestInput record={{ ...record, request }} cut={cut} reader={{ page, value: vi.fn(), content: vi.fn() }} retry={vi.fn()} />);
  expect(await screen.findByText('frozen summary')).toBeTruthy();
  const history = screen.getByText(`Retained history · ${action === 'append' ? 1 : 2}`);
  expect(history.closest('details')!.open).toBe(false);
  if (action === 'append') expect(await screen.findByText('same value')).toBeTruthy();
  else expect(screen.queryByText('same value')).toBeNull();
  expect(page.mock.calls.map(call => call[2])).toEqual(action === 'append' ? [0, 2] : [0]);
  fireEvent.click(history);
  expect(await screen.findByText('same value', { selector: 'details pre' })).toBeTruthy();
  expect(page.mock.calls.at(-1)?.[2]).toBe(1);
});

it.each(['blocking', 'overflow', 'proactive', 'manual'] as const)('places only the first actual %s adoption before its request in the same Turn', mode => {
  const turn = { attempt_id: 'turn', step_id: '1' };
  const withinTurn = mode === 'blocking' || mode === 'overflow';
  const operation = traceRecord(withinTurn ? 3 : 2, { kind: 'compaction', request: null, compaction: { mode, outcome: 'committed' },
    location: withinTurn ? turn : {} });
  const user = traceRecord(withinTurn ? 2 : 3, { kind: 'user', request: null, location: turn });
  const adopting = traceRecord(4, { location: turn });
  adopting.request!.compaction_adoption = { checkpoint_id: 'used', summary_ordinal: 0 };
  const following = traceRecord(5, { location: turn });
  following.request!.input_relation = { action: 'append', start_ordinal: 2 };
  const records = withinTurn ? [user, operation] : [operation, user];
  const show = (rows: typeof records) => <Trajectory cache={replaceTrace({ records: rows, read_cut: cut })} onSelect={vi.fn()} onLoadDetail={vi.fn()} loadEarlier={vi.fn()} />;
  const view = render(show(records));
  expect(view.container.querySelector('[data-input-owner]')).toBeNull();
  view.rerender(show([...records, adopting, following]));
  const boundaries = view.container.querySelectorAll('[data-display-type="InputBoundary"]');
  expect(boundaries).toHaveLength(1);
  const boundary = boundaries[0]!;
  expect(boundary.getAttribute('data-attempt')).toBe('turn');
  expect(boundary.getAttribute('data-owner')).toBe(adopting.id);
  expect(boundary.getAttribute('data-turn-start')).toBeNull();
  const request = view.container.querySelector(`[data-request-owner="${adopting.id}"]`)!;
  expect(boundary.compareDocumentPosition(request) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
});

it('reads the adopted request only after explicit inspection and leaves an unconfirmed relation unmarked', async () => {
  const adopted = { ...record, request: { ...record.request!, compaction_adoption: { checkpoint_id: 'checkpoint', summary_ordinal: 0 } } };
  const next = traceRecord(6);
  next.request!.input_relation = { action: 'independent', reason: 'unconfirmed' };
  const fields = { page: vi.fn<TraceFieldReader['page']>(async (owner, domain, offset) => pageAt(owner,domain,offset)), value: vi.fn(), content: vi.fn() };
  const cache = { ...replaceTrace({ records: [adopted,next], read_cut: cut }), fields };
  const load = vi.fn();
  render(<Trajectory cache={cache} onSelect={vi.fn()} onLoadDetail={load} loadEarlier={vi.fn()} />);
  const open = screen.getByRole('button', { name: 'Using compacted context · View input' });
  expect(screen.queryByText('Context updated')).toBeNull();
  expect(fields.page).not.toHaveBeenCalled();
  expect(load).not.toHaveBeenCalled();
  await act(async () => { open.click(); });
  expect(screen.getByText('frozen summary')).toBeTruthy();
  expect(fields.page).toHaveBeenCalledTimes(1);
  expect(load).not.toHaveBeenCalled();
  expect(open.getAttribute('aria-expanded')).toBe('true');
  fireEvent.click(screen.getByRole('button', { name: 'Close details' }));
  expect(document.activeElement).toBe(open);
  expect(open.getAttribute('aria-expanded')).toBe('false');
  fireEvent.click(document.querySelector<HTMLButtonElement>(`[data-request-owner="${next.id}"]`)!);
  expect(screen.getByRole('tab', { name: 'Request input' })).toBeTruthy();
  expect(fields.page).toHaveBeenCalledTimes(1);
});
