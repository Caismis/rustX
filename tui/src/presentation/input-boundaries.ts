import type { TraceRecord } from '../../../protocol/app-server/v100.ts';
import type { InputSelection } from '../app-server/request-input.ts';
import type { TranscriptEntry } from './state.ts';

export interface InputBoundary {
  id: string;
  selection?: InputSelection;
  label: string;
  checkpoint?: string;
  response?: string;
  previous?: string;
  next?: string;
  owner?: string;
}

export function inputBoundaries(records: readonly TraceRecord[], choices: readonly InputSelection[] = []): InputBoundary[] {
  const rows: InputBoundary[] = [];
  let previous: string | undefined;
  let waiting: InputBoundary[] = [];
  for (const record of records) {
    if (record.message_id && ['user', 'assistant', 'tool'].includes(record.kind)) {
      for (const row of waiting) row.next = record.message_id;
      waiting = [];
      previous = record.message_id;
    }
    const request = record.request;
    if (record.kind !== 'request' || !request) continue;
    const relation = request.input_relation;
    const label = request.compaction_adoption ? 'Using compacted context'
      : relation.action === 'independent' && (relation.reason === 'header_changed' || relation.reason === 'input_shortened') ? 'Context updated' : undefined;
    if (!label) continue;
    const row = { id: record.id, selection: choices.find(choice => choice.record.id === record.id), label, checkpoint: request.compaction_adoption?.checkpoint_id, owner: record.location.attempt_id ?? undefined, response: request.assistant_message_id ?? undefined, previous };
    rows.push(row);
    waiting.push(row);
  }
  return rows;
}

export function boundarySeats(transcript: readonly TranscriptEntry[], boundaries: readonly InputBoundary[], activeOwner?: string) {
  const seats = new Map<number, InputBoundary[]>();
  if (!boundaries.length) return seats;
  const messages = new Map<string, number>();
  for (const [index, entry] of transcript.entries()) if ('messageId' in entry) messages.set(entry.messageId, index);
  for (const row of boundaries) {
    const after = row.previous && messages.get(row.previous);
    const seat = (row.response ? messages.get(row.response) : undefined) ?? (row.next ? messages.get(row.next) : undefined)
      ?? (typeof after === 'number' ? after + 1 : undefined) ?? (row.owner && row.owner === activeOwner ? transcript.length : undefined);
    if (seat === undefined) continue;
    const group = seats.get(seat) ?? [];
    group.push(row);
    seats.set(seat, group);
  }
  return seats;
}
