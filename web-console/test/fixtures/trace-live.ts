import {traceRefreshed} from '../fixture';
import type { Request } from '../../../protocol/app-server/v104';
import { checkpoint, type Server } from '../fixture';
import { nativeTraceFixture } from '../native-trace-fixture';
import { requestDetail, traceRecord, traceTool } from '../trace-fixture';

/** Native tool location followed by TraceChanged-only tail publications. */
export function traceFollowing(server: Server, historical = false) {
  const tool = traceTool(7, { state: 'running', has_detail: false });
  const records = [traceRecord(6, { kind: 'user', request: null, has_detail: false, preview: { text: 'Run the command and report the result', truncated: false } }), tool];
  if (historical) for (let n = 8; n < 166; n++) records.push(traceRecord(n, { kind: 'assistant', request: null, has_detail: false, preview: { text: `Historical event ${n}`, truncated: false } }));
  const saved = server.snapshots.get('A')!;
  saved.trace = { records: records.slice(-32), next_cursor: historical ? records.at(-32)!.position : null };
  let revision = 1;
  const page = (before?: string | null) => {
    const end = before ? records.findIndex(record => record.position === before) : records.length;
    if (end < 0) throw Error('Unknown native continuation');
    const start = Math.max(0, end - 32);
    return { read_cut: { ...checkpoint(saved).read_cut, revision: String(revision) }, records: records.slice(start, end), next_cursor: start ? records[start]!.position : null };
  };
  const locator = { occurrence: { locator: { type: 'by_message_id' as const, message_id: 'assistant-7' }, block_index: 0 }, call_id: 'call-7', tool_id: 'tool-bash' };
  server.handlers.set('session/traceLocateTool', () => ({ type: 'trace_tool_location', location: { record_id: tool.id, page: { ...page(), records: records.slice(0, 32), next_cursor: null } } }));
  server.handlers.set('session/trace', request => {
    if (request.method !== 'session/trace') throw Error('Trace method');
    return { refreshed: traceRefreshed(request), type: 'trace', page: page(request.params.before) };
  });
  window.traceFollowingFixture = {
    locate: () => server.client.locateToolTrace('A', locator),
    ids: () => server.client.getSnapshot().views.A.trace!.page.records.map(record => record.id),
    gaps: () => server.client.getSnapshot().views.A.trace!.gaps?.length ?? 0,
    append(text: string) {
      records[1] = { ...tool, state: 'completed' };
      records.push(traceRecord(records.length + 6, { kind: 'assistant', request: null, has_detail: false, preview: { text, truncated: false } }));
      revision++;
      server.socket.deliver({ jsonrpc: '2.0', method: 'session/event', params: { target: server.target('A'), cursor: String(++server.cursor), event: { type: 'trace_changed' } } });
    },
  };
}
declare global { interface Window { traceFollowingFixture: { locate(): Promise<boolean>; append(text: string): void; ids(): string[]; gaps(): number } } }

/** Real App/Trace cache with controlled native events and deferred field reads. */
export function liveTrace(server: Server) {
  let revision = 1, record = traceRecord(4, { state: 'running' });
  const make = (model: string) => {
    const detail = requestDetail(4); detail.request!.model = model;
    detail.request!.options = Array.from({ length: 40 }, (_, n) => ({ name: `native_option_${n}`, value: { value: `Original frozen value ${n}`, truncated: false } }));
    return nativeTraceFixture(record, detail, { ...checkpoint(server.snapshots.get('A')!).read_cut, revision: String(revision) });
  };
  let native = make('ORIGINAL_MODEL');
  const sources = new Map([[native.page.read_cut.revision, native]]);
  const saved = server.snapshots.get('A')!;
  saved.trace = { records: [record], next_cursor: null };
  saved.attempt = { attempt_id: 'attempt-a', phase: { type: 'running' }, turn: 1, execution_settings: { resource_revision: '1', approval_mode: 'plan' } };
  server.handlers.set('session/traceHistoryDetail', () => ({ type: 'session_trace_history_detail', conversation_id: native.page.read_cut.conversation_id, page: native.page }));
  server.handlers.set('session/trace', request => ({refreshed:traceRefreshed(request), type: 'trace', page: { read_cut: native.page.read_cut, records: [record], next_cursor: null } }));
  server.handlers.set('session/tracePage', request => {
    if (request.method !== 'session/tracePage') throw Error('page');
    return { type: 'checkpoint_page', page: sources.get(request.params.cut.revision)!.original.page(request.params.cut, request.params.domain, request.params.offset, () => true) };
  });
  server.handlers.set('session/traceValueRead', request => {
    if (request.method !== 'session/traceValueRead') throw Error('value');
    return { type: 'checkpoint_value_chunk', chunk: sources.get(request.params.cut.revision)!.original.value(request.params.cut, request.params, request.params.offset, () => true) };
  });
  const publish = () => server.update('A', { ...server.snapshots.get('A')!, trace: { records: [record], next_cursor: null } });
  const pending = new Set<Request>();
  let older: typeof record | undefined;
  const hold = (method: Request['method']) => {
    for (const row of server.requests) if (row.request.method === method) pending.add(row.request);
    server.held.add(method);
  };
  window.traceLiveFixture = {
    holdSummary() {
      older = record; hold('session/trace');
      server.socket.deliver({ jsonrpc: '2.0', method: 'session/event', params: { target: server.target('A'), cursor: String(++server.cursor), event: { type: 'trace_changed' } } });
    },
    releaseSummary() {
      server.held.delete('session/trace');
      const request = server.requests.find(row => row.request.method === 'session/trace' && !pending.has(row.request))!.request;
      pending.add(request); server.socket.success(request, {refreshed:traceRefreshed(request), type: 'trace', page: { read_cut: native.page.read_cut, records: [older!], next_cursor: null } });
    },
    async run(count: number) {
      for (let index = 0; index < count; index++) {
        record = { ...record, timing: { ...record.timing, duration_ms: String(++revision) } };
        await publish(); await new Promise(resolve => setTimeout(resolve, 16));
      }
    },
    async change() {
      hold('session/traceHistoryDetail');
      record = { ...record, preview: { text: 'Native content changed', truncated: false } };
      revision++; native = make('UPDATED_MODEL'); sources.set(native.page.read_cut.revision, native);
      await publish();
    },
    releaseHeader() {
      hold('session/traceValueRead');
      const request = server.requests.find(row => row.request.method === 'session/traceHistoryDetail' && !pending.has(row.request))!.request;
      pending.add(request); server.reply(request);
    },
    releaseContent() {
      server.held.delete('session/traceValueRead');
      for (const { request } of server.requests) if (request.method === 'session/traceValueRead' && !pending.has(request)) { pending.add(request); server.reply(request); }
    },
    reads: () => server.requests.filter(row => row.request.method === 'session/traceHistoryDetail').length,
    summaries: () => server.requests.filter(row => row.request.method === 'session/trace').length,
    values: () => server.requests.filter(row => row.request.method === 'session/traceValueRead').length,
  };
}
declare global { interface Window { traceLiveFixture: { holdSummary(): void; releaseSummary(): void; summaries(): number; run(count: number): Promise<void>; change(): Promise<void>; releaseHeader(): void; releaseContent(): void; reads(): number; values(): number } } }
