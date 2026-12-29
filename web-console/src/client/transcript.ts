import { transcriptWindowReady } from './history-policy';
import { attemptOwnerKey } from '../../../protocol/app-server/attempt-identity';
import type { ContentBinding, ConversationReadCut, ConversationWindow, ConversationWindowAt, ObservedTurn, ObservedTurnPage, RuntimeClientTranscriptEntry, RuntimeClientTranscriptPage } from '../../../protocol/app-server/v108';
import { messageDescriptor } from '../../../protocol/app-server/message-descriptor';
import { contentRefKey } from '../../../protocol/app-server/content-identity';

export const HISTORY_PAGE_SIZE = 32;
export const TURN_PAGE_SIZE = 64;
/** A gesture retains the exact outline cut; ordinal zero is only a local live anchor. */
export type TurnSelection = { turn: ObservedTurn; cut?: ConversationReadCut } | number;
/** Wire counts remain exact; native navigation coordinates and viewport geometry are safe integers. */
export function turnPageCount(page: ObservedTurnPage): number {
  if(typeof page.total!=='string'||page.total.length>20||!/^(0|[1-9][0-9]*)$/.test(page.total))throw new Error('Native Turn directory total is unavailable.');
  const total = BigInt(page.total);
  if (total < 0n || total > BigInt(Number.MAX_SAFE_INTEGER)) throw new Error(`Native Turn directory is unavailable at its exact total ${page.total}.`);
  return Number(total);
}
export const HISTORY_PAGE_MAX_BYTES = 8 * 1024 * 1024;
const HISTORY_MAX_ENTRIES = 512;
const entryCount = (page: RuntimeClientTranscriptPage) => (page.entries?.length ?? 0) + (page.deferred_entries?.length ?? 0);
const historyEncoder = new TextEncoder();
function exceedsHistoryBudget(page: RuntimeClientTranscriptPage) {
  return entryCount(page) > HISTORY_MAX_ENTRIES
    || historyEncoder.encode(JSON.stringify(page)).byteLength > HISTORY_PAGE_MAX_BYTES;
}
export interface TranscriptCache {
  page: RuntimeClientTranscriptPage;
  epoch: number;
  /** Disjoint head transitions (replace or a forward slide past held rows):
   * hydration should re-check coverage of the new head. Ordinary overlap
   * merges keep the generation. */
  generation?: number;
  gaps?: TranscriptGap[];
  /** Native continuation below the oldest cached range. */
  older?: string | null;
  window?: ConversationWindow;
  loading?: boolean;
  /** Passive initial hydration must preserve tail following, unlike a reader's prepend. */
  initialLoading?: boolean;
  error?: string;
}
export function entryIdentity(entry: RuntimeClientTranscriptEntry): string {
  const item = entry.item;
  return item.type === 'message' ? `message:${item.message.id}`
    : item.type === 'attempt_terminal' ? `attempt:${attemptOwnerKey(item.turn)}`
    : item.type === 'workflow_delivery' ? `workflow-delivery:${item.sequence}`
    : `interaction:${item.event_id}`;
}
function merge(older: RuntimeClientTranscriptEntry[], newer: RuntimeClientTranscriptEntry[]) {
  const freshMessages = new Set(newer.flatMap(entry => entry.item.type === 'message' ? [entry.item.message.id] : []));
  const entries = new Map(older.filter(entry => entry.item.type !== 'message' || !freshMessages.has(entry.item.message.id)).map(entry => [entry.cursor, entry]));
  for (const entry of newer) entries.set(entry.cursor, entry);
  return [...entries.values()].sort((a, b) => BigInt(a.cursor) < BigInt(b.cursor) ? -1 : 1);
}
function pageRows(page: RuntimeClientTranscriptPage) {
  return new Map([
    ...(page.deferred_entries ?? []).map(item => [item.offset, messageDescriptor(item.value)?.identity != null
      ? `message:${messageDescriptor(item.value)!.identity}` : item.identity] as const),
    ...(page.entries ?? []).map(entry => [entry.cursor, entryIdentity(entry)] as const),
  ]);
}
function mergePages(older: RuntimeClientTranscriptPage, newer: RuntimeClientTranscriptPage): RuntimeClientTranscriptPage {
  const fresh = pageRows(newer);
  const freshIdentities = new Set(fresh.values());
  const entries = merge((older.entries ?? []).filter(entry => !fresh.has(entry.cursor) && !freshIdentities.has(entryIdentity(entry))), newer.entries ?? []);
  const oldRows = pageRows(older);
  const deferred = new Map((older.deferred_entries ?? []).filter(item => !fresh.has(item.offset) && !freshIdentities.has(oldRows.get(item.offset)!)).map(item => [item.offset, item]));
  for (const item of newer.deferred_entries ?? []) deferred.set(item.offset, item);
  for (const entry of entries) deferred.delete(entry.cursor);
  const collections = new Map((older.collections ?? []).map(frontier => [frontier.domain, frontier]));
  for (const frontier of newer.collections ?? []) collections.set(frontier.domain, frontier);
  const drafts = new Map((older.model_recovery?.drafts ?? []).filter(draft => !fresh.has(draft.cursor)).map(draft => [draft.cursor, draft]));
  for (const draft of newer.model_recovery?.drafts ?? []) drafts.set(draft.cursor, draft);
  const chains = new Map([...(older.model_recovery?.chains ?? []), ...(newer.model_recovery?.chains ?? [])].map(chain => [
    JSON.stringify([chain.step.conversation_id, chain.step.attempt_id, chain.step.step_id]), chain,
  ]));
  return { ...newer, entries, deferred_entries: [...deferred.values()].sort((a,b) => BigInt(a.offset) < BigInt(b.offset) ? -1 : 1),
    ...(drafts.size || chains.size ? { model_recovery: { drafts: [...drafts.values()], chains: [...chains.values()] } } : {}),
    collections: [...collections.values()], content: pageBindings(entries, [older, newer]) };
}
function pageBindings(entries: RuntimeClientTranscriptEntry[], pages: RuntimeClientTranscriptPage[]): ContentBinding[] {
  const bindings = new Map<string,ContentBinding>();
  for (const page of pages) for (const binding of page.content ?? []) {
    const path=[...binding.path],position=path.indexOf('entries');
    if(position>=0) {
      const row=page.entries?.[Number(path[position+1])];
      const loaded=row && entries.findIndex(entry=>entry.cursor===row.cursor && entryIdentity(entry)===entryIdentity(row));
      if(loaded===undefined || loaded<0)continue;
      path[position+1]=String(loaded);
    }
    bindings.set(contentRefKey(binding.content_ref),{...binding,path});
  }
  return [...bindings.values()];
}
const joinedContent=new WeakMap<ContentBinding[],WeakMap<ContentBinding[],ContentBinding[]>>();
const emptyContent:ContentBinding[]=[];
export function transcriptContent(history: TranscriptCache|undefined, current: ContentBinding[]) {
  const historical=history?.page.content??emptyContent;
  let byHistory=joinedContent.get(current);if(!byHistory){byHistory=new WeakMap();joinedContent.set(current,byHistory);}
  const retained=byHistory.get(historical);if(retained)return retained;
  const bindings=new Map((history?.page.content ?? []).map(binding=>[contentRefKey(binding.content_ref),binding]));
  for(const binding of current)bindings.set(contentRefKey(binding.content_ref),binding);
  const result=[...bindings.values()];byHistory.set(historical,result);return result;
}
export function replaceTranscript(page: RuntimeClientTranscriptPage, previous?: TranscriptCache): TranscriptCache {
  return { page, epoch: (previous?.epoch ?? 0) + 1, generation: (previous?.generation ?? 0) + 1 };
}
export function refreshTranscript(previous: TranscriptCache | undefined, page: RuntimeClientTranscriptPage): TranscriptCache {
  const next = mergeLiveTranscript(previous, page);
  return next.window || !exceedsHistoryBudget(next.page) ? next : replaceTranscript(page, previous);
}
function mergeLiveTranscript(previous: TranscriptCache | undefined, page: RuntimeClientTranscriptPage): TranscriptCache {
  if (!previous) return replaceTranscript(page);
  if (previous.window) return previous;
  const fresh = pageRows(page);
  const held = pageRows(previous.page);
  const overlap = [...held].some(([cursor, identity]) => fresh.get(cursor) === identity);
  if (!overlap) {
    if (held.size && fresh.size) {
      const positions = (rows: Map<number | string, string>) => [...rows.keys()].map(key => BigInt(key));
      const newest = positions(held).reduce((a, b) => a > b ? a : b);
      const oldest = positions(fresh).reduce((a, b) => a < b ? a : b);
      if (newest < oldest) {
        const gaps = oldest > newest + 1n
          ? [...(previous.gaps ?? []), { after: newest, before: oldest }]
          : previous.gaps;
        const older = olderCursor(previous);
        return { ...previous, gaps, older, generation: (previous.generation ?? 0) + 1,
          page: { ...mergePages(previous.page, page), next_cursor: older ?? gapCursor(gaps) } };
      }
    }
    return replaceTranscript(page, previous);
  }
  const head = [...fresh.keys()].map(BigInt);
  const gaps = previous.gaps?.length && head.length
    ? fillTranscriptGaps(previous.gaps, head.reduce((a, b) => a < b ? a : b), head.reduce((a, b) => a > b ? a : b) + 1n)
    : previous.gaps;
  return { ...previous, gaps, page: { ...mergePages(previous.page, page), next_cursor: olderCursor(previous) ?? gapCursor(gaps) } };
}
export function transcriptRepairs(cache: TranscriptCache | undefined, live: RuntimeClientTranscriptPage) {
  if (!cache || cache.window) return [];
  const fresh = new Set((live.entries ?? []).map(entryIdentity));
  return (cache.page.entries ?? []).filter(entry => entry.item.type === 'message' && !fresh.has(entryIdentity(entry))
    && (entry.response_pending || entry.tool_calls?.some(tool => tool.state.type !== 'settled')));
}
/** Replace only the requested row, retaining native source bindings and viewport identity. */
export function repairTranscript(cache: TranscriptCache, window: ConversationWindow, original: RuntimeClientTranscriptEntry): TranscriptCache {
  installTranscriptWindow(window);
  const entry = window.page.entries?.find(entry => entry.cursor === original.cursor && entryIdentity(entry) === entryIdentity(original));
  if (!entry || window.target_cursor !== original.cursor) throw new Error('Native transcript refresh returned a different message.');
  const entries = (cache.page.entries ?? []).map(row => entryIdentity(row) === entryIdentity(original) && row.cursor === original.cursor ? entry : row);
  const patch = { ...window.page, entries: [entry], content: pageBindings([entry], [window.page]) };
  return { ...cache, page: { ...cache.page, entries, content: pageBindings(entries, [cache.page, patch]) } };
}
export const turnKey = attemptOwnerKey;
export const turnAnchor = (id: Parameters<typeof attemptOwnerKey>[0]) => `turn:${turnKey(id)}`;
interface TranscriptGap { after: bigint; before: bigint }
export interface OlderTranscriptPage { before: string; page: RuntimeClientTranscriptPage; window?: ConversationWindow }
const olderCursor = (cache: TranscriptCache): string | null => cache.older === undefined ? cache.page.next_cursor ?? null : cache.older;
const gapCursor = (gaps: TranscriptGap[] | undefined): string | null => gaps?.length ? String(gaps[0].before) : null;

function fillTranscriptGaps(gaps: TranscriptGap[], from: bigint, before: bigint): TranscriptGap[] {
  return gaps.flatMap(gap => {
    if (before <= gap.after + 1n || from >= gap.before) return [gap];
    const remaining: TranscriptGap[] = [];
    if (from > gap.after + 1n) remaining.push({ after: gap.after, before: from });
    if (before < gap.before) remaining.push({ after: before - 1n, before: gap.before });
    return remaining;
  });
}
export const transcriptCoverageComplete = (cache: TranscriptCache): boolean => !cache.gaps?.length;
export function transcriptHydrated(cache: TranscriptCache) {
  return transcriptCoverageComplete(cache)
    && (entryCount(cache.page) + HISTORY_PAGE_SIZE > HISTORY_MAX_ENTRIES || transcriptWindowReady(cache.page.entries ?? []));
}
export const transcriptCoverageTarget = (cache: TranscriptCache): string | null => gapCursor(cache.gaps) ?? olderCursor(cache);

export function prependTranscript(cache: TranscriptCache, page: RuntimeClientTranscriptPage): TranscriptCache {
  validateTranscriptPage(page);
  const merged = { ...mergePages(page, cache.page), next_cursor: page.next_cursor };
  if (exceedsHistoryBudget(merged)) return cache;
  return { ...cache, loading: false, error: undefined, page: merged };
}

/** Merge an older page chain into the cache live at commit time so the head
 * keeps rows received during the request. Each page closes the range it
 * covered and can extend the native continuation below the cache. */
export function acceptOlderTranscriptPage(latest: TranscriptCache, fetchedPages: OlderTranscriptPage[]): TranscriptCache {
  let merged = latest.page;
  let older = olderCursor(latest);
  let gaps = latest.gaps ?? [];
  for (const { before, page, window } of fetchedPages) {
    const combined = mergePages(page, merged);
    if (window && exceedsHistoryBudget(combined)) {
      if (latest.initialLoading) break;
      return installTranscriptWindow(window, latest);
    }
    merged = combined;
    const upper = BigInt(before);
    const next = page.next_cursor ?? null;
    if (gaps.length) {
      const positions = [...pageRows(page).keys()].map(BigInt);
      const lower = next === null ? 0n : positions.reduce((oldest, position) => position < oldest ? position : oldest, upper);
      gaps = fillTranscriptGaps(gaps, positions.length || next === null ? lower : BigInt(next), upper);
    }
    if (older !== null && upper >= BigInt(older) && (next === null || BigInt(next) < BigInt(older))) older = next;
  }
  return { ...latest, gaps, older, loading: false, initialLoading: false, error: undefined,
    page: { ...merged, next_cursor: older ?? gapCursor(gaps) } };
}

export async function readTranscriptPages(
  history: TranscriptCache,
  at: ConversationWindowAt,
  current: () => boolean,
  fetchWindow: (at: ConversationWindowAt) => Promise<ConversationWindow>,
  latest: () => TranscriptCache,
) {
  const added: RuntimeClientTranscriptEntry[] = [];
  const fetched: OlderTranscriptPage[] = [];
  let next = history;
  for (let remaining = HISTORY_MAX_ENTRIES / HISTORY_PAGE_SIZE; remaining && current(); remaining--) {
    const window = await fetchWindow(at);
    if (!current()) return;
    if ('cut' in at && at.cut && !sameReadCut(window.cut, at.cut)) throw new Error('Invalid native history cut.');
    const previous = next;
    if (at.type === 'older' && window.page.next_cursor != null && BigInt(window.page.next_cursor) >= BigInt(at.before)) throw new Error('Invalid native history page.');
    if (at.type === 'older' && !history.window) {
      validateTranscriptPage(window.page);
      const page = { before: at.before, page: window.page, window };
      next = acceptOlderTranscriptPage(next, [page]);
      if (next.epoch !== history.epoch && fetched.length) break;
      fetched.push(page);
    } else {
      next = extendTranscriptWindow(window, next, at.type === 'older');
      if (next.epoch !== history.epoch && added.length) return previous;
    }
    added.push(...window.page.entries ?? []);
    if (at.type !== 'older' || next.epoch !== history.epoch) break;
    if (history.initialLoading ? transcriptHydrated(next) : transcriptWindowReady(added)) break;
    const before = history.initialLoading ? transcriptCoverageTarget(next) : next.page.next_cursor;
    if (before == null || before === at.before) break;
    at = { type: 'older', before, cut: window.cut };
  }
  if (current()) return fetched.length ? acceptOlderTranscriptPage(latest(), fetched) : next;
}

export function validateTranscriptPage(page: RuntimeClientTranscriptPage) {
  if (entryCount(page) > HISTORY_PAGE_SIZE || exceedsHistoryBudget(page)) throw new Error('Native history page exceeds the browser reading bound.');
}

export function installTranscriptWindow(window: ConversationWindow, previous?: TranscriptCache): TranscriptCache {
  validateTranscriptPage(window.page);
  return { ...replaceTranscript(window.page, previous), window };
}

export function extendTranscriptWindow(window: ConversationWindow, previous: TranscriptCache, older: boolean): TranscriptCache {
  installTranscriptWindow(window);
  const existing = { ...previous.page, entries: (previous.page.entries ?? []).filter(entry => BigInt(entry.cursor) <= BigInt(window.cut.transcript)),
    deferred_entries: (previous.page.deferred_entries ?? []).filter(item => BigInt(item.offset) <= BigInt(window.cut.transcript)) };
  const page = { ...mergePages(existing, window.page), next_cursor: older ? window.page.next_cursor : previous.page.next_cursor };
  if (exceedsHistoryBudget(page)) return installTranscriptWindow(window, previous);
  return { ...previous, page, loading: false, error: undefined, window: { ...window, page,
    newer_cursor: older ? previous.window?.newer_cursor ?? null : window.newer_cursor,
  } };
}

/** Combine finite historical presentation and the independently current native tail.
 * Overlap is replaced by current native entries, never duplicated. */
export function transcriptPresentation(history: TranscriptCache | undefined, live: RuntimeClientTranscriptPage) {
  if (!history) return live.entries ?? [];
  return history.window ? merge(history.page.entries ?? [], live.entries ?? []) : history.page.entries ?? [];
}

export function sameReadCut(a: ConversationReadCut, b: ConversationReadCut) {
  return a.conversation_id === b.conversation_id && a.journal === b.journal
    && a.transcript === b.transcript && a.mutation_revision === b.mutation_revision
    && a.ledger_through === b.ledger_through && a.surface_revision === b.surface_revision
    && a.transcript_total === b.transcript_total && a.pending_through === b.pending_through && a.pending_total === b.pending_total;
}
