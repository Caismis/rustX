import { isUtf8 } from 'node:buffer';
import { matchesKey, SelectList, type Focusable } from '@earendil-works/pi-tui';
import { requestInputMessage, retainedAfterSummary } from '../../../../protocol/app-server/request-input.ts';
import type { CheckpointPageItem, TraceRequestMessage } from '../../../../protocol/app-server/v107.ts';
import type { FrozenInputReader, InputSelection } from '../../app-server/request-input.ts';
import type { AppServerSession } from '../../app-server/session.ts';
import { compactDiagnostic } from '../../diagnostic-text.ts';
import { sanitizeField } from '../../sanitize.ts';
import { selectListTheme } from '../theme.ts';
import { InspectionView } from './inspection-view.ts';
import type { PopupContent } from './popup-frame.ts';

type Action = { label: string; open: () => void };
type Screen = { title: string; rows: Action[]; selected: number } | { title: string; body: InspectionView; more?: () => void };
type ChoicePage = Awaited<ReturnType<AppServerSession['requestChoices']>>;
type Message = { message: TraceRequestMessage; ordinal: number };

function shortBody(message: TraceRequestMessage) {
  const first = message.blocks[0];
  return first?.type === 'text' || first?.type === 'refusal' ? sanitizeField(first.text.text.slice(0, 100).replace(/\s+/g, ' ')) : '';
}

type RequestSession = Pick<AppServerSession, 'requestChoices' | 'frozenInput'>;
type RangeText = { bytes: Uint8Array; escape: string; quoted: boolean };

function rangeText(range: Awaited<ReturnType<FrozenInputReader['range']>>, previous?: RangeText) {
  const bytes = Buffer.concat([previous?.bytes ?? Buffer.alloc(0), range.bytes]);
  let end = bytes.length;
  while (range.next != null && end > bytes.length - 3 && end > 0 && !isUtf8(bytes.subarray(0, end))) end--;
  const text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes.subarray(0, end));
  const quoted = previous?.quoted ?? (range.representation === 'canonical_json_v1' && text.startsWith('"'));
  const carry: RangeText = { bytes: bytes.subarray(end), escape: '', quoted };
  if (!quoted) return { body: text, carry };
  let fragment = (previous?.escape ?? '') + (previous ? text : text.slice(1));
  if (range.next == null) fragment = fragment.slice(0, -1);
  const complete = /^(?:[^"\\]|\\(?:["\\/bfnrt]|u[\da-fA-F]{4}))*/.exec(fragment)![0];
  carry.escape = fragment.slice(complete.length);
  if (carry.escape.length > 5 || range.next == null && carry.escape) throw Error('Invalid request text.');
  return { body: String(JSON.parse(`"${complete}"`)), carry };
}

export class RequestInputView implements PopupContent, Focusable {
  focused = false;
  responseNeeded = false;
  readonly #session: RequestSession;
  readonly #change: () => void;
  readonly #close: () => void;
  readonly #stack: Screen[] = [];
  #screen: Screen = { title: 'Request input', body: new InspectionView({ title: 'Request input', body: 'Loading…' }) };
  #list?: SelectList;
  #height = 8;
  #revision = 0;
  #closed = false;
  #reader?: FrozenInputReader;
  #choicePage?: ChoicePage;
  #selected?: InputSelection;

  constructor(session: RequestSession, change: () => void, close: () => void) {
    this.#session = session;
    this.#change = change;
    this.#close = close;
  }

  openBoundary(traceId: string, choice?: InputSelection) {
    if (!choice || choice.record.id !== traceId || !choice.cut) {
      this.#text('Request input', 'Request source unavailable.');
      return;
    }
    this.#open(choice);
  }

  start(history = false) {
    this.#load(async current => {
      const page = await this.#requests(current);
      if (!page) return;
      this.#choicePage = page;
      if (!page.choices.length) this.#text('Request input', 'No model requests yet.');
      else if (history) this.#history(page);
      else this.#open(page.choices[0]!);
    });
  }

  async #requests(current: () => boolean, before?: string) {
    for (;;) {
      const page = await this.#session.requestChoices(before);
      if (!current()) return;
      if (page.choices.length || !page.before) return page;
      before = page.before;
    }
  }

  retire() { this.#closed = true; }
  popupTitle() { return this.#screen.title; }
  popupFooter() {
    const screen = this.#screen;
    return [...(this.responseNeeded ? ['Response needed · Esc to review'] : []), 'rows' in screen ? '↑↓ choose · Enter open' : `↑↓ scroll${screen.more ? ' · N more' : ''}`, `${this.#selected ? 'H requests · ' : ''}${this.#stack.length ? '← back · ' : ''}Esc close`];
  }
  setBodyHeight(height: number) {
    if (height !== this.#height) { this.#height = height; this.#list = undefined; }
    if ('body' in this.#screen) this.#screen.body.setBodyHeight(height);
  }
  render(width: number) {
    if ('body' in this.#screen) return this.#screen.body.render(width);
    const screen = this.#screen;
    if (!this.#list) {
      const items = screen.rows.map((row, index) => ({ value: String(index), label: sanitizeField(row.label) }));
      const list = new SelectList(items, Math.max(1, this.#height - 1), selectListTheme, { maxPrimaryColumnWidth: 160 });
      list.setSelectedIndex(screen.selected);
      list.onSelectionChange = item => { screen.selected = Number(item.value); this.#change(); };
      list.onSelect = item => screen.rows[Number(item.value)]?.open();
      this.#list = list;
    }
    return this.#list.render(width);
  }
  invalidate() { if ('body' in this.#screen) this.#screen.body.invalidate(); }
  handleInput(data: string) {
    if (matchesKey(data, 'escape')) { this.#close(); return; }
    if (matchesKey(data, 'left') || matchesKey(data, 'backspace')) {
      const previous = this.#stack.pop();
      if (previous) { this.#revision++; this.#show(previous); }
    } else if (data.toLowerCase() === 'h' && this.#selected) {
      if (this.#screen.title !== 'Choose request') this.#choose();
    } else if ('rows' in this.#screen) this.#list?.handleInput(data);
    else if (data.toLowerCase() === 'n') this.#screen.more?.();
    else this.#screen.body.handleInput(data);
  }

  #push() { this.#stack.push(this.#screen); }
  #show(screen: Screen) { this.#screen = screen; this.#list = undefined; this.#change(); }
  #menu(title: string, rows: Action[]) { this.#show({ title, rows, selected: 0 }); }
  #text(title: string, text: string, more?: () => void) {
    const body = new InspectionView({ title, body: sanitizeField(text, true), verbatim: true });
    body.onChange = this.#change;
    this.#show({ title, body, more });
  }
  #load(read: (current: () => boolean) => Promise<void>, otherReads: () => Action[] = () => []) {
    const revision = ++this.#revision;
    const current = () => !this.#closed && revision === this.#revision;
    const previous = this.#screen;
    this.#text(previous.title, 'Loading…');
    void read(current).catch(error => {
      if (!current()) return;
      const available = otherReads();
      const partial = this.#stack.length > 0 || available.length > 0;
      this.#menu(partial ? 'Some input unavailable' : 'Request input unavailable', [
        { label: 'Retry read', open: () => this.#load(read, otherReads) },
        ...available,
        { label: 'Details', open: () => { this.#push(); this.#text('Read details', compactDiagnostic(error)); } },
      ]);
    });
  }
  #choose() {
    this.#revision++;
    this.#push();
    if (this.#choicePage) this.#history(this.#choicePage);
    else this.start(true);
  }
  #history(page: ChoicePage) {
    if (page.choices.length) this.#choicePage = page;
    const rows = page.choices.map(choice => ({
      label: [choice.request.compaction_adoption && 'Using compacted context', choice.title, !choice.cut && 'Unavailable'].filter(Boolean).join(' · '),
      open: () => this.#open(choice),
    }));
    if (page.before) rows.push({ label: 'Older requests', open: () => this.#load(async current => {
      const older = await this.#requests(current, page.before);
      if (older) this.#history(older);
    }) });
    if (rows.length) this.#menu('Choose request', rows);
    else this.#text('Choose request', 'No earlier requests.');
  }
  #open(choice: InputSelection) {
    this.#stack.length = 0;
    this.#selected = choice;
    this.#reader = undefined;
    this.#messages(choice, 0);
  }
  #messages(choice: InputSelection, offset: number, retainedCount = 0) {
    this.#load(async current => {
      const reader = this.#session.frozenInput(choice);
      this.#reader = reader;
      const page = await reader.page('messages', offset);
      if (!current()) return;
      const rows: Action[] = [this.#fields('System', 'effective_system_prompt'), this.#fields('Tools', 'tools')];
      const relation = choice.request.input_relation;
      let count = retainedCount;
      let history: Message[] = [];
      const flush = () => {
        const group = history;
        if (group.length) rows.push({ label: `Retained history · ${group.length}`, open: () => {
          this.#push(); this.#menu('Retained history', group.map(entry => this.#messageRow(entry)));
        } });
        history = [];
      };
      for (const item of page.items) {
        const ordinal = Number(item.offset);
        let message: TraceRequestMessage;
        try { message = requestInputMessage(item, choice.request); }
        catch (error) {
          flush();
          const readable = item.value == null && item.deferred && item.identity === `messages.${ordinal}`;
          rows.push({ label: readable ? 'Input item · View content' : 'Input item unavailable', open: () => {
            this.#push();
            if (readable) this.#value('Input item', 'messages', ordinal, []);
            else this.#text('Read details', compactDiagnostic(error));
          } });
          continue;
        }
        if (ordinal === 0) count = retainedAfterSummary(choice.request, message, Number(page.total));
        const entry = { message, ordinal };
        const retained = choice.request.compaction_adoption ? ordinal > 0 && ordinal <= count
          : relation.action === 'reuse' || relation.action === 'append' && ordinal < relation.start_ordinal;
        if (!message.compaction_summary && retained) history.push(entry);
        else { flush(); rows.push(this.#messageRow(entry)); }
      }
      flush();
      if (page.next_offset != null) rows.push({ label: 'More input', open: () => { this.#push(); this.#messages(choice, Number(page.next_offset), count); } });
      rows.push(this.#fields('Hook context', 'hook_context'), this.#fields('Request details', 'input_header'), { label: 'Choose request', open: () => this.#choose() });
      this.#menu(`Request input · ${choice.title}`, rows);
    }, () => this.#reader ? [this.#fields('System', 'effective_system_prompt'), this.#fields('Tools', 'tools'), this.#fields('Request details', 'input_header')] : []);
  }
  #messageRow({ message, ordinal }: Message): Action {
    const label = message.compaction_summary ? 'Context · After compaction' : message.role[0]!.toUpperCase() + message.role.slice(1);
    const preview = message.compaction_summary ? 'Enter to expand' : shortBody(message);
    return { label: [label, preview, message.input_unavailable && 'Partially available'].filter(Boolean).join(' · '), open: () => {
      this.#push(); this.#blocks(message, ordinal, label, 0);
    } };
  }
  #blocks(message: TraceRequestMessage, ordinal: number, label: string, offset: number) {
    const field = `messages.${ordinal}.blocks`;
    this.#load(async current => {
      const page = await this.#reader!.page(field, offset);
      if (!current()) return;
      const rows = page.items.map(item => {
        const block = message.blocks[Number(item.offset)];
        const value = item.value;
        const type = value && typeof value === 'object' && 'type' in value && typeof value.type === 'string' ? value.type : block?.type;
        const body = type === 'text' || type === 'refusal' || type === 'reasoning' && !(block?.type === 'reasoning' && block.text_absent);
        const preview = block && 'text' in block ? block.text.text.slice(0, 120).replace(/\s+/g, ' ') : '';
        return { label: [type ?? 'Content', preview].filter(Boolean).join(' · '), open: () => {
          this.#push(); this.#value(label, field, Number(item.offset), body ? ['text', 'text'] : []);
        } };
      });
      if (page.next_offset != null) rows.push({ label: 'More blocks', open: () => { this.#push(); this.#blocks(message, ordinal, label, Number(page.next_offset)); } });
      if (message.input_unavailable) rows.push({ label: 'Some content unavailable', open: () => { this.#push(); this.#text(label, 'Some input content is unavailable.'); } });
      rows.push({ label: `Source · ${message.role}`, open: () => { this.#push(); this.#value('Source', 'messages', ordinal, ['provenance']); } });
      this.#menu(label, rows);
    });
  }
  #fields(title: string, field: string): Action {
    return { label: title, open: () => { this.#push(); this.#fieldPage(title, field, 0); } };
  }
  #fieldPage(title: string, field: string, offset: number) {
    this.#load(async current => {
      const page = await this.#reader!.page(field, offset);
      if (!current()) return;
      const key = (item: CheckpointPageItem) => item.key?.preview ?? item.identity.slice(field.length + 1);
      if (field === 'effective_system_prompt') {
        const text = page.items.find(item => key(item) === 'text');
        if (!text) throw Error('Frozen system prompt unavailable.');
        this.#value(title, field, Number(text.offset), []);
        return;
      }
      const rows = page.items.map(item => {
        const value = item.value;
        if (field === 'hook_context' && value && typeof value === 'object' && 'reason' in value && 'run_id' in value) {
          const label = `${value.reason} · ${value.run_id}`;
          return { label, open: () => { this.#push(); this.#text(title, JSON.stringify(value, null, 2)); } };
        }
        const name = value && typeof value === 'object' && 'name' in value && typeof value.name === 'string' ? value.name : key(item);
        return { label: name, open: () => { this.#push(); this.#value(name, field, Number(item.offset), []); } };
      });
      if (page.next_offset != null) rows.push({ label: 'More', open: () => { this.#push(); this.#fieldPage(title, field, Number(page.next_offset)); } });
      if (field === 'input_header') rows.push({ label: 'Request and sources', open: () => {
        const { request, record } = this.#selected!;
        this.#push(); this.#text('Request and sources', JSON.stringify({ request: request.request_id, location: record.location, predecessor: request.predecessor, relation: request.input_relation, adoption: request.compaction_adoption }, null, 2));
      } });
      if (rows.length) this.#menu(title, rows); else this.#text(title, 'None');
    });
  }
  #value(title: string, field: string, ordinal: number, path: string[], offset = 0, end?: number, previous?: RangeText) {
    this.#load(async current => {
      const range = await this.#reader!.range(field, ordinal, path, offset, end);
      if (!current()) return;
      const { body, carry } = rangeText(range, previous);
      this.#text(title, body, range.next == null ? undefined : () => { this.#push(); this.#value(title, field, ordinal, path, range.next, range.readable_end, carry); });
    });
  }
}
