import { attemptOwnerKey } from '../../../protocol/app-server/attempt-identity.ts';
import { messageDescriptors } from './message-descriptors.ts';
import { contentRefKey } from '../../../protocol/app-server/content-identity.ts';
import { displayInteraction } from './interaction-display.ts';
import type { ContentBinding } from '../../../protocol/app-server/v108.ts';
import { contentBindings, observationCheckpoint, statusIdentity } from '../../../protocol/app-server/projection.ts';

import type {
  AgentStatusView,
  RuntimeClientCursor,

  RuntimeClientSnapshot,
  RuntimeClientTranscriptEntry,
  RuntimeClientTranscriptPage,
  SessionModelView,
} from "../protocol/app-server.ts";
import { EXACT_ZERO, compareExact } from "../protocol/app-server.ts";

import { sanitizeTodos } from "./todos.ts";
import type {
  PresentationState,
  StreamingBlock,
  StreamingMessage,
  TranscriptEntry,
} from "./state.ts";

/** The initial state of a client that has not attached yet. */
export function emptyPresentationState(
  sessionModel: SessionModelView | null,
): PresentationState {
  return {
    conversationId: "",
    workflows: { revision: EXACT_ZERO, runs: [], omitted_runs: 0 },
    cursor: EXACT_ZERO,
    transcript: [],
    inbound: { pending: [], last_drain: undefined },
    pendingInteractions: [],
    messageDescriptors: [],
    deferredTranscriptEntries: [],
    jobs: [],
    agents: [],
    statuses: [],
    context: { compaction_in_progress: false, compaction_count: 0 },
    capabilities: { revision: EXACT_ZERO, tools: [], skills: [] },
    resources: emptyResources(),
    sessionModel,
    modelStatus: null,
    effectivePlugins: null,
    settingsEvidence: "live_session",
    todos: undefined,
    goal: null,
    runtimeShutdown: false,
    durabilityFailure: null,
    effectiveApprovalMode: "plan",
  };
}

function emptyResources(): PresentationState["resources"] {
  return {
    inspection: {
      definitions: [], resource_diagnostics: [],
      main: null,
      agents: {},
      workflows: {},
      sources: {},
      skills: [],
      skill_diagnostics: [],
    },
    revision: EXACT_ZERO,
    context_files: [],
    agent_profile: false,
  };
}


const historyBindings = new WeakMap<PresentationState,ContentBinding[]>();
const nativeSnapshots = new WeakMap<PresentationState, RuntimeClientSnapshot>();
export function replaceFromSnapshot(snapshot: RuntimeClientSnapshot, cursor: RuntimeClientCursor, previous?: PresentationState): PresentationState {
  let state = presentSnapshot(snapshot, cursor);
  if (previous?.conversationId === snapshot.conversation_id) {
    state = {...state, ...mergeNativeTranscript(previous, state)};
    preserveHistoryBindings(previous, state);
  }
  reconcileCompactionNotices(previous, state);
  nativeSnapshots.set(state, snapshot);
  return state;
}
export function withLiveText(state: PresentationState, blockIndex: number, text: string): PresentationState {
  const transcript = state.transcript.map(entry => {
    if (entry.kind !== "streaming") return entry;
    const blocks = entry.blocks.map(block => {
      if (block.blockIndex !== blockIndex || block.kind === "tool_call" || block.text.length >= text.length) return block;
      return {...block, text};
    });
    return {...entry, blocks};
  });
  const next = {...state, transcript};
  const snapshot = nativeSnapshots.get(state);
  if (snapshot) nativeSnapshots.set(next, snapshot);
  const bindings = historyBindings.get(state);
  if (bindings) historyBindings.set(next, bindings);
  return next;
}

export function presentationCheckpoint(state: PresentationState) {
  const snapshot = nativeSnapshots.get(state);
  return snapshot && observationCheckpoint(snapshot);
}
export function deferredContent(state: PresentationState) {
  const snapshot = nativeSnapshots.get(state);
  const bindings=new Map((historyBindings.get(state) ?? []).map(binding=>[contentRefKey(binding.content_ref),binding]));
  for(const binding of snapshot ? contentBindings(snapshot) : [])bindings.set(contentRefKey(binding.content_ref),binding);
  for(const entry of state.transcript) {
    if(entry.kind!=='committed'&&entry.kind!=='attempt_terminal')continue;
    const process=entry.kind==='committed'?entry.turnProcess:entry.turn;
    const reference=process?.outcome==='completed'&&process.final_message_id_deferred?process.final_message_id_source:undefined;
    if(reference)bindings.set(contentRefKey(reference),{path:['transcript',entry.cursor,'turn_process','final_message_id'],content_ref:reference,deferred:true});
  }
  for(const descriptor of messageDescriptors(state)) {
    const process=descriptor.turn_process;
    const reference=process?.outcome==='completed'&&process.final_message_id_deferred?process.final_message_id_source:undefined;
    if(reference)bindings.set(contentRefKey(reference),{path:['message_descriptors',JSON.stringify(descriptor.locator),'turn_process','final_message_id'],content_ref:reference,deferred:true});
  }
  for(const [index,status] of state.statuses.entries()) {
    if(status.rendered_ref) bindings.set(contentRefKey(status.rendered_ref),{path:['statuses',String(index),'rendered'],content_ref:status.rendered_ref,deferred:true});
    const metadata=status.opportunities.fresh_inbound?.target_metadata_ref;
    if(metadata) bindings.set(contentRefKey(metadata),{path:['statuses',String(index),'opportunities','fresh_inbound','target_metadata'],content_ref:metadata,deferred:true});
  }
  return [...bindings.values()].filter(binding=>binding.deferred);
}
function settledSummaryNotices(context: PresentationState['context']): string[] {
  return (context.compaction_operations ?? [])
    .filter(({status}) => status.phase === 'failed' && status.waiting_attempt_id != null)
    .map(({status}) => compactionNoticeKey(status));
}

export function compactionNoticeKey(status: { operation_id: string; admission_generation: string }): string {
  return JSON.stringify([status.operation_id, status.admission_generation]);
}

function checkpointAdvanced(before: PresentationState['context'], after: PresentationState['context']): boolean {
  const activation = after.projection_head?.activation_id ?? after.latest_compaction?.activation_id;
  const previous = before.projection_head?.activation_id ?? before.latest_compaction?.activation_id;
  return activation != null && activation !== previous && BigInt(activation) > BigInt(previous ?? 0);
}

function reconcileCompactionNotices(previous: PresentationState | undefined, next: PresentationState): void {
  const prior = previous?.conversationId === next.conversationId ? previous : undefined;
  const observed = new Set(prior ? settledSummaryNotices(prior.context) : []);
  const dismissed = new Set(prior?.dismissedCompactionNotices);
  const advanced = prior != null && checkpointAdvanced(prior.context, next.context);
  const committed = (next.context.compaction_operations ?? []).filter(({ status }) => status.phase === 'committed');
  const current = new Set(settledSummaryNotices(next.context));
  for (const { status } of next.context.compaction_operations ?? []) {
    const key = compactionNoticeKey(status);
    if (current.has(key) && ((advanced && observed.has(key))
      || committed.some(item => BigInt(item.status.admission_generation) > BigInt(status.admission_generation)))) dismissed.add(key);
  }
  const retained = [...dismissed].filter(key => current.has(key));
  if (retained.length) next.dismissedCompactionNotices = retained;
  else delete next.dismissedCompactionNotices;
}


type TranscriptView = Pick<PresentationState, 'transcript' | 'transcriptNextCursor' | 'statistics' | 'deferredTranscriptEntries'>;


function snapshotTranscript(snapshot: RuntimeClientSnapshot): TranscriptView {
  const history = (snapshot.transcript.entries ?? []).map(transcriptEntryFromWire);
  const through = snapshot.transcript.source_cut?.read.transcript;
  if (through != null) {
    for (const descriptor of snapshot.message_descriptors ?? []) {
      const cursor = descriptor.transcript_cursor;
      if (descriptor.role !== 'assistant' || cursor == null || compareExact(cursor, through) <= 0) continue;
      const message = snapshot.messages.find(item => item.id === descriptor.identity);
      if (message) history.push(transcriptEntryFromWire({
        cursor,
        item: { type: 'message', message },
        response_pending: true,
        tool_calls: descriptor.tool_calls,
      }));
    }
  }
  return {
    transcript: orderTranscript([...history, ...streamingRows(snapshot)]),
    statistics: snapshot.transcript.statistics,
    transcriptNextCursor: snapshot.transcript.next_cursor ?? undefined,
    deferredTranscriptEntries: boundedDeferred(snapshot.transcript.deferred_entries ?? []),
  };
}


function presentSnapshot(
  snapshot: RuntimeClientSnapshot,
  cursor: RuntimeClientCursor,
): PresentationState {
  return { ...snapshotTranscript(snapshot), ...nativeFields(snapshot), cursor };
}

function streamingRows(snapshot: RuntimeClientSnapshot): StreamingMessage[] {
  const attempt = snapshot.attempt ?? undefined;
  const inFlight = attempt?.in_flight ?? undefined;
  if (attempt === undefined || inFlight === undefined) return [];
  return [{
    kind: "streaming",
    key: `streaming:${attemptOwnerKey({conversation_id:snapshot.conversation_id,...attempt})}:${inFlight.message_id}`,
    attemptId: attempt.attempt_id ?? undefined,
    attemptSource: attempt.attempt_id_source ?? undefined,
    messageId: inFlight.message_id,
    blocks: (inFlight.blocks ?? []).map(
      (block): StreamingBlock =>
        block.type === "tool_call"
          ? {
              kind: "tool_call",
              blockIndex: block.block_index,
              callId: block.call_id ?? undefined,
              toolId: block.tool_id ?? undefined,
              name: block.name,
              argumentsText: block.arguments,
            }
          : {
              kind: block.type,
              blockIndex: block.block_index,
              text: block.text,
            },
    ),
  }];
}

function nativeFields(snapshot: RuntimeClientSnapshot): Omit<PresentationState, keyof TranscriptView | 'cursor'> {
  const attempt = snapshot.attempt ?? undefined;
  return {
    conversationId: snapshot.conversation_id,
    goal: snapshot.goal ?? null,
    workflows: snapshot.workflows,
    attempt:
      attempt === undefined
        ? undefined
        : {
            attemptId: attempt.attempt_id ?? undefined,
            attemptSource: attempt.attempt_id_source ?? undefined,
            phase: attempt.phase,
            turn: attempt.turn,
            lastUsage: attempt.last_usage ?? undefined,
            model: attempt.model ?? undefined,
            executionSettings: attempt.execution_settings ?? undefined,
            foreground: [...(attempt.foreground ?? [])],
          },
    inbound: {
      pending: [...(snapshot.inbound.pending ?? [])],
      last_drain: snapshot.inbound.last_drain ?? undefined,
    },
    pendingInteractions: (snapshot.pending_interactions ?? []).map(displayInteraction),
    messageDescriptors: [...snapshot.message_descriptors],
    jobs: [...(snapshot.jobs ?? [])],
    agents: [...(snapshot.agents ?? [])],
    statuses: dedupeStatuses(snapshot.statuses ?? []),
    context: snapshot.context ?? {
      compaction_in_progress: false,
      compaction_count: 0,
    },
    capabilities: snapshot.capabilities,
    resources: snapshot.resources ?? emptyResources(),
    // The runtime derives the list from the whole Ledger, so this is the
    // one repair path for it too: an attach, a resume, and a reload after
    // compaction all open on exactly the list canonical history holds,
    // however far back the last `todo_write` result now sits.
    //
    // `null` is the composition fact and is kept as `undefined`: a runtime
    // that composes no Todo extension has no current list, which is not the
    // same as an empty one (Issue #259).
    todos:
      snapshot.todos === null || snapshot.todos === undefined
        ? undefined
        : sanitizeTodos(snapshot.todos),
    sessionModel: snapshot.model ?? null,
    modelStatus: snapshot.model_status ?? null,
    effectivePlugins: snapshot.effective_plugins ?? null,
    settingsEvidence: snapshot.settings_evidence,
    runtimeShutdown: snapshot.shutting_down,
    durabilityFailure: snapshot.durability_failure ?? null,
    effectiveApprovalMode: snapshot.effective_approval_mode,
  };
}

function mergeNativeTranscript(state: TranscriptView, fresh: TranscriptView): TranscriptView {
  const incoming = fresh.transcript.filter(isDurableTranscriptEntry);
  const previous = state.transcript.filter(isDurableTranscriptEntry);
  if (!incoming.some(entry => previous.some(old => old.key === entry.key && old.cursor === entry.cursor))) return fresh;
  const first = incoming[0]!;
  if (compareExact(first.cursor, previous[0]!.cursor) < 0) return fresh;
  const older: DurableTranscriptEntry[] = [];
  for (const old of previous) {
    const match = incoming.find(entry => entry.key === old.key || entry.cursor === old.cursor);
    if (match) {
      if (match.key !== old.key || match.cursor !== old.cursor) return fresh;
    } else {
      if (compareExact(old.cursor, first.cursor) >= 0 ||
          (old.kind === "committed" && old.nativeFactsPending)) return fresh;
      older.push(old);
    }
  }
  return {
    ...fresh,
    ...boundedHistory([...older, ...fresh.transcript], state.transcriptNextCursor, 'newest'),
  };
}

function boundedDeferred(rows: import('../../../protocol/app-server/v108.ts').CheckpointPageItem[]) {
 const unique=new Map(rows.map(row=>[row.offset,row])),kept:import('../../../protocol/app-server/v108.ts').CheckpointPageItem[]=[];let bytes=0;
 for(const row of [...unique.values()].reverse()){const size=new TextEncoder().encode(JSON.stringify(row)).length;if(kept.length===512||bytes+size>4*1024*1024)break;bytes+=size;kept.push(row);}
 return kept.reverse();
}
const HISTORY_CACHE_BYTES = 8 * 1024 * 1024;
const HISTORY_CACHE_ITEMS = 512;
const historyBytes = new WeakMap<DurableTranscriptEntry, number>();
const historyEncoder = new TextEncoder();

function boundedHistory(
  entries: TranscriptEntry[],
  before: TranscriptView['transcriptNextCursor'],
  keep: 'oldest' | 'newest',
) {
  const streaming = entries.filter(entry => entry.kind === 'streaming');
  const durable = entries.filter(isDurableTranscriptEntry);
  const retained: DurableTranscriptEntry[] = [];
  let bytes = 0;
  if (keep === 'newest') durable.reverse();
  for (const entry of durable) {
    if (retained.length === HISTORY_CACHE_ITEMS) break;
    let size = historyBytes.get(entry);
    if (size == null) {
      size = historyEncoder.encode(JSON.stringify(entry)).length;
      historyBytes.set(entry, size);
    }
    if (bytes + size > HISTORY_CACHE_BYTES) break;
    bytes += size;
    retained.push(entry);
  }
  if (keep === 'newest') retained.reverse();
  const evictedOlder = keep === 'newest' && retained.length < durable.length;
  return {
    transcript: [...retained, ...streaming],
    transcriptNextCursor: evictedOlder ? retained[0]?.cursor : before,
  };
}

function preserveHistoryBindings(previous:PresentationState,next:PresentationState,incoming:ContentBinding[] = []) {
 const ids=new Set(next.transcript.filter(isDurableTranscriptEntry).map(entry=>entry.kind==='committed'?entry.message.id:undefined));
 const merged=new Map<string,ContentBinding>();
 for(const binding of [...historyBindings.get(previous)??[],...incoming]) {
   if(binding.content_ref.source.type==='canonical_message_block' && binding.content_ref.source.locator.type==='by_message_id' && !ids.has(binding.content_ref.source.locator.message_id))continue;
   merged.set(contentRefKey(binding.content_ref),binding);
 }
 const values=[...merged.values()];let bytes=0;const kept:ContentBinding[]=[];
 for(const binding of values){bytes+=new TextEncoder().encode(JSON.stringify(binding)).length;if(kept.length>=4096||bytes>4*1024*1024)break;kept.push(binding);}
 historyBindings.set(next,kept);
}
export function mergeTranscriptPage(
  state: PresentationState,
  page: RuntimeClientTranscriptPage,
): PresentationState {
  const older = (page.entries ?? []).map(transcriptEntryFromWire);
  const merged = deduplicateTranscript([...state.transcript, ...older]);
  const next = {
    ...state,
    deferredTranscriptEntries: boundedDeferred([...state.deferredTranscriptEntries, ...page.deferred_entries ?? []]),
    ...boundedHistory(orderTranscript(merged), page.next_cursor ?? undefined, 'oldest'),
  };
  const native=nativeSnapshots.get(state);if(native)nativeSnapshots.set(next,native);preserveHistoryBindings(state,next,[...page.content??[],...(page.deferred_entries??[]).flatMap(row=>row.content)]);
  return next;
}

function transcriptEntryFromWire(
  entry: RuntimeClientTranscriptEntry,
): TranscriptEntry {
  switch (entry.item.type) {
    case "workflow_delivery":
      return { kind: "workflow_delivery", key: `workflow-delivery:${entry.item.sequence}`, cursor: entry.cursor, item: entry.item };
    case "attempt_terminal":
      return { kind: "attempt_terminal", key: `attempt:${attemptOwnerKey(entry.item.turn)}`, cursor: entry.cursor, turn: entry.item.turn };
    case "message": {
      const messageId = messageIdOf(entry.item.message);
      return {
        kind: "committed",
        key: `committed:${messageId}`,
        messageId,
        cursor: entry.cursor,
        message: entry.item.message,
        ...(entry.tool_calls==null?{}:{toolCalls:[...entry.tool_calls]}),
        nativeFactsPending: entry.response_pending === true || (entry.tool_calls ?? []).some(call => call.state.type !== "settled"),
        ...(entry.completed_response == null ? {} : { completedResponse: entry.completed_response }),
        ...(entry.turn_process == null ? {} : { turnProcess: entry.turn_process }),
      };
    }
    case "interaction_requested":
      return {
        kind: "interaction_requested",
        key: `interaction-requested:${entry.item.event_id}`,
        cursor: entry.cursor,
        eventId: entry.item.event_id,
        timestamp: entry.item.timestamp,
        attemptId: entry.item.attempt_id,
        turnId: entry.item.turn_id,
        interactionId: entry.item.interaction_id,
        subject: entry.item.subject,
      };
    case "interaction_settled":
      return {
        kind: "interaction_settled",
        key: `interaction-settled:${entry.item.event_id}`,
        cursor: entry.cursor,
        eventId: entry.item.event_id,
        timestamp: entry.item.timestamp,
        attemptId: entry.item.attempt_id,
        turnId: entry.item.turn_id,
        interactionId: entry.item.interaction_id,
        settlement: entry.item.settlement,
      };
    case "configuration_applied":
      return {
        kind: "configuration_applied",
        key: `configuration:${entry.item.event_id}`,
        cursor: entry.cursor,
        change: entry.item.change,
      };
  }
}


type DurableTranscriptEntry = Exclude<TranscriptEntry, StreamingMessage>;

function isDurableTranscriptEntry(
  entry: TranscriptEntry,
): entry is DurableTranscriptEntry {
  return entry.kind !== "streaming";
}

function orderTranscript(transcript: TranscriptEntry[]): TranscriptEntry[] {
  const durable = transcript
    .filter(isDurableTranscriptEntry)
    .sort((left, right) => compareExact(left.cursor, right.cursor));
  const streaming = transcript.filter((entry) => entry.kind === "streaming");
  return [...durable, ...streaming];
}

function deduplicateTranscript(transcript: TranscriptEntry[]): TranscriptEntry[] {
  const seen = new Map<string, TranscriptEntry>();
  for (const entry of transcript) {
    const existing = seen.get(entry.key);
    if (
      existing !== undefined &&
      isDurableTranscriptEntry(existing) &&
      isDurableTranscriptEntry(entry) &&
      existing.cursor !== entry.cursor
    ) {
      throw new Error(
        `transcript fact ${entry.key} has conflicting durable cursors`,
      );
    }
    if (existing === undefined) {
      seen.set(entry.key, entry);
    }
  }
  return [...seen.values()];
}

function dedupeStatuses(statuses: AgentStatusView[]): AgentStatusView[] {
  const seen = new Set<string>();
  const kept: AgentStatusView[] = [];
  for (const status of statuses) {
    const identity = statusIdentity(status);
    if (seen.has(identity)) {
      continue;
    }
    seen.add(identity);
    kept.push(status);
  }
  return kept;
}

function messageIdOf(message: {
  id?: string;
  role?: string;
}): string {
  return message.id ?? "";
}


/** Durable read-only history while runtime preparation is pending. */
export function historyPresentation(conversationId: string, page: import('../protocol/app-server.ts').RuntimeClientTranscriptPage): PresentationState {
  return { ...emptyPresentationState(null), conversationId, transcript: (page.entries ?? []).map(transcriptEntryFromWire), statistics: page.statistics, transcriptNextCursor: page.next_cursor ?? undefined, deferredTranscriptEntries:boundedDeferred(page.deferred_entries??[]) };
}
