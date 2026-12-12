import { sameTarget } from '../../../protocol/app-server/attachment-identity.ts';
import { canonicalLocatorKey, checkpointReadCutKey } from '../../../protocol/app-server/content-identity.ts';
import { validateObservationCut } from '../../../protocol/app-server/observation.ts';
import { readTraceSelectedWindow } from '../../../protocol/app-server/trace-field.ts';
import { validateCanonicalInspectionPage } from '../../../protocol/app-server/trace-inspection.ts';
import type { CheckpointPage, CheckpointReadCut, TraceRecord, TraceRequestSummary } from '../../../protocol/app-server/v89.ts';
import type { SessionReadPort } from './session-readers.ts';

export interface InputSelection {
  record: TraceRecord;
  request: TraceRequestSummary;
  cut?: CheckpointReadCut;
  title: string;
  retained: ReadonlySet<string>;
}

function requestTime(record: TraceRecord) { return record.timing.started_at.split('T')[1]?.replace(/Z$/, '') ?? record.timing.started_at; }

export async function requestChoices(port: SessionReadPort, before?: string) {
  const target = port.target();
  const epoch = port.epoch();
  const { page } = await port.call('session/trace', { target, before, limit: 32 }, 'trace');
  if (port.epoch() !== epoch || port.released() || port.serverClosed() || !sameTarget(target, port.target())) throw Error('Request history unavailable.');
  if (page.next_cursor != null && page.next_cursor === before) throw Error('Request history did not advance.');
  const choices: InputSelection[] = [];
  for (let index = page.records.length - 1; index >= 0; index--) {
    const record = page.records[index]!;
    if (record.kind !== 'request' || !record.request) continue;
    const cut = page.record_cuts?.[record.id] ?? page.read_cut;
    const prior = page.records.slice(0, index);
    const owner = record.location.attempt_id;
    const turn = owner && prior.find(row => row.kind === 'attempt' && row.location.attempt_id === owner);
    const title = [
      turn && `Turn ${requestTime(turn).slice(0, 8)}`,
      record.location.step_id && `Step ${record.location.step_id}`,
      record.timing.started_at.replace('T', ' ').replace(/Z$/, ''),
      record.request.retry_number > 0 && `Retry ${record.request.retry_number}`,
    ].filter(Boolean).join(' · ');
    const retained = new Set<string>();
    for (const row of prior) {
      if (row.request?.accepted_message_locator) retained.add(canonicalLocatorKey(row.request.accepted_message_locator));
      if (owner && row.location.attempt_id && row.location.attempt_id !== owner) {
        if (row.message_id) retained.add(canonicalLocatorKey({ type: 'by_message_id', message_id: row.message_id }));
        if (row.context?.locator) retained.add(canonicalLocatorKey(row.context.locator));
      }
    }
    choices.push({ record, request: record.request, cut: cut ?? undefined, title, retained });
  }
  return { choices, records: page.records, before: page.next_cursor ?? undefined };
}

export class FrozenInputReader {
  readonly #port: SessionReadPort;
  readonly #cut: CheckpointReadCut;
  readonly #id: string;
  readonly #root: string;
  readonly #target: ReturnType<SessionReadPort['target']>;
  readonly #totals = new Map<string, string>();
  readonly #pages = new Map<string, Promise<CheckpointPage>>();
  readonly #ranges = new Map<string, ReturnType<typeof readTraceSelectedWindow>>();

  constructor(port: SessionReadPort, selection: InputSelection) {
    const { record, cut } = selection;
    if (!cut || !/^trace:[0-9]+$/.test(record.id)) throw Error('Request source unavailable.');
    validateObservationCut(cut, port.target().conversation_id, null, cut.revision);
    this.#target = port.target();
    this.#port = port;
    this.#cut = cut;
    this.#id = record.id;
    this.#root = `trace.records.${record.id.slice(6)}.detail.request`;
  }

  matches(selection: InputSelection) {
    return this.#current() && selection.record.id === this.#id && selection.cut != null && checkpointReadCutKey(selection.cut) === checkpointReadCutKey(this.#cut);
  }

  #current() {
    return !this.#port.released() && !this.#port.serverClosed() && sameTarget(this.#port.target(), this.#target);
  }

  page(field: string, offset = 0) {
    if (!this.#current()) return Promise.reject(Error('Request page unavailable.'));
    const domain = `${this.#root}.${field}`;
    const key = `${domain}:${offset}`;
    const held = this.#pages.get(key);
    if (held) return held;
    const cut = this.#cut;
    const work = this.#port.call('conversation/checkpointPage', {
      target: this.#target, agent_id: null, cut, domain, offset, limit: 16,
    }, 'checkpoint_page').then(({ page }) => {
      if (!this.#current() || page.domain !== domain || page.cursor !== cut.revision || checkpointReadCutKey(page.read_cut) !== checkpointReadCutKey(cut)) throw Error('Request page unavailable.');
      validateCanonicalInspectionPage(page, offset, this.#totals.get(domain) ?? page.total, offset > 0);
      this.#totals.set(domain, page.total);
      return page;
    }).catch(error => { this.#pages.delete(key); throw error; });
    this.#pages.set(key, work);
    return work;
  }

  range(field: string, ordinal: number, path: string[], offset: number, end?: number) {
    const cut = this.#cut;
    if (!this.#current()) return Promise.reject(Error('Request range unavailable.'));
    const source = { domain: `${this.#root}.${field}`, item_offset: ordinal, path };
    const key = JSON.stringify([field, ordinal, path, offset]);
    const held = this.#ranges.get(key);
    if (held) return held;
    const work = readTraceSelectedWindow(source, cut, offset, async at => (await this.#port.call('conversation/checkpointValueRead', {
      target: this.#target, agent_id: null, cut, ...source, offset: at, max_bytes: 8192,
    }, 'checkpoint_value_chunk')).chunk, () => this.#current(), end).catch(error => { this.#ranges.delete(key); throw error; });
    this.#ranges.set(key, work);
    return work;
  }
}
