import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { CheckpointPage, CheckpointReadCut, TraceRequestMessage } from '../../protocol/app-server/v88';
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

it('pins pages to the opened request cut, retries only the missing range and preserves equal occurrences', async () => {
  let fail = true;
  const page = vi.fn<TraceFieldReader['page']>(async (owner, domain, offset, current) => {
    expect(current()).toBe(true);
    if (offset === 1 && fail) throw Error('missing page');
    return pageAt(owner, domain, offset);
  });
  const reader = { page, value: vi.fn(), content: vi.fn() };
  const props = { record: { ...record, request: { ...record.request!, input_relation: { action: 'independent', reason: 'unconfirmed' } as const } }, records: [record], cut, reader, retry: vi.fn() };
  const view = render(<RequestInput {...props} />);
  expect(await screen.findByText('frozen summary')).toBeTruthy();
  fireEvent.click(screen.getByText('Load more'));
  expect(await screen.findByText('Some input is unavailable')).toBeTruthy();
  expect(screen.getByText('frozen summary')).toBeTruthy();
  fail = false;
  fireEvent.click(screen.getByRole('button', { name: /retry/i }));
  expect(await screen.findByText('same value')).toBeTruthy();
  view.rerender(<RequestInput {...props} cut={{ ...cut, revision: '9', through: '9' }} records={[record, traceRecord(8)]} />);
  await act(async () => { fireEvent.click(screen.getByText('Load more')); });
  expect(screen.getAllByText('same value')).toHaveLength(2);
  expect([...view.container.querySelectorAll('[data-input-ordinal]')].map(el => el.getAttribute('data-input-ordinal'))).toEqual(['0','1','2']);
  expect(page.mock.calls.map(([owner, domain, offset]) => [owner.revision, domain, offset])).toEqual([0,1,1,2].map(offset => ['6','trace.records.5.detail.request.messages',offset]));
  expect(reader.value).not.toHaveBeenCalled();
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
