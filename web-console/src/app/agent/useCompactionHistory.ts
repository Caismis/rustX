import { useRef, useState } from 'react';
import { entryReadCut, sameEntryReadCut } from '../../../../protocol/app-server/content-identity';
import type { ObservationReadCut, RuntimeClientProjectionHeadView } from '../../../../protocol/app-server/v108';
import { canActivateHistory } from '../../bindings/projection';
import type { AppServerClient } from '../../client/app-server';
import { sameValue, useClientSelector } from '../../client/selectors';
import { useReadSnapshot } from '../useReadSnapshot';

const PAGE = 16n;
type SummaryPage = { key: string; active?: RuntimeClientProjectionHeadView; records: RuntimeClientProjectionHeadView[]; error?: string };
type Marker = { head: RuntimeClientProjectionHeadView; command: boolean };

async function historyPage(client: AppServerClient, id: string, node: string, entry: ObservationReadCut, start: bigint, current: () => boolean) {
  const admission = await client.admitSessionOperation(id, current);
  if (!admission) throw Error('Projection history source changed.');
  const records: RuntimeClientProjectionHeadView[] = [];
  let offset = start, total: string | undefined;
  for (;;) {
    const limit = Number(PAGE) - records.length;
    const { page } = await client.request({ method: 'session/historyPage', params: {
      session_id: id, node_id: node, cut: entryReadCut(entry), domain: 'projections', offset: Number(offset), limit,
    } }, 'checkpoint_page', undefined, admission);
    total ??= page.total;
    if (!admission.current() || page.domain !== 'projections' || page.read_cut.conversation_id !== entry.read.conversation_id
      || !sameEntryReadCut(page.read_cut.source_cut, entry) || total !== page.total || page.items.length > limit) throw Error('Projection history source changed.');
    for (const item of page.items) {
      const head = item.value as RuntimeClientProjectionHeadView | undefined;
      if (!head || item.offset !== String(offset) || item.identity !== head.activation_id || head.activation_id !== String(BigInt(total) - offset)
        || typeof head.transcript_anchor !== 'string') throw Error('Projection history page did not advance.');
      records.push(head);
      offset++;
    }
    if (offset > BigInt(total) || (offset === BigInt(total) ? page.next_offset != null : !page.items.length || page.next_offset !== String(offset))) throw Error('Projection history page did not advance.');
    if (page.next_offset == null || records.length === Number(PAGE)) return records.reverse();
  }
}

/** One explicit native metadata page plus the active head. Retained display
 * data never retains permission to perform a read after its owner changes. */
export function useCompactionHistory(client: AppServerClient, sessionId: string | undefined, enabled: boolean, retained?: { owner: symbol; keep: boolean }) {
  const facts = useClientSelector(client, state => {
    const view = sessionId ? state.views[sessionId] : undefined;
    const entry = canActivateHistory(view) && view?.preview?.conversationId === view?.nodeConversationId
      ? view?.preview?.history.page.source_cut : undefined;
    return { entry, node: view?.nodeId, generation: state.generation, revision: view?.attachmentIntentRevision, observation: view?.attachmentObservation,
      current: enabled && state.connection === 'connected' && (!!entry || view?.attachment === 'attached'),
      authority: state.authorityId, target: view?.target,
      receipt: view?.compactionRequest?.receipt,
      head: entry ? undefined : view?.snapshot?.context?.projection_head };
  }, sameValue);
  const scope = JSON.stringify([facts.authority, sessionId, facts.target?.conversation_id, facts.target?.runtime_incarnation,
    facts.entry && [facts.generation, facts.revision, facts.node, entryReadCut(facts.entry)]]);
  const [navigation, navigate] = useState<{ scope: string; after: string }>();
  const latestStart = facts.head && BigInt(facts.head.activation_id) > PAGE ? (BigInt(facts.head.activation_id) - PAGE).toString() : '0';
  const after = navigation?.scope === scope ? navigation.after : latestStart;
  const [retry, setRetry] = useState(0);
  const activation = facts.head?.activation_id;
  const key = JSON.stringify([activation, after, retry]);
  const presentation = useRef<{ owner: symbol; scope: string; records: Marker[] }>(undefined);
  if (!retained?.keep || presentation.current?.owner !== retained.owner) presentation.current = undefined;
  const page = useReadSnapshot<SummaryPage>((signal, publish, previous) => {
    if (!sessionId || !activation && !facts.entry) return;
    const { entry, node } = facts;
    const current = () => {
      if (signal.aborted) return false;
      if (!entry) return client.isAttachmentObservationCurrent(sessionId, facts.observation);
      const state = client.getSnapshot(), view = state.views[sessionId];
      return state.generation === facts.generation && state.authorityId === facts.authority && canActivateHistory(view)
        && view?.nodeId === node && view?.attachmentIntentRevision === facts.revision && sameEntryReadCut(view?.preview?.history.page.source_cut, entry);
    };
    const result = entry && node ? historyPage(client, sessionId, node, entry, BigInt(after), current)
      : client.projections(sessionId, after).then(page => page.records);
    void result.then(records => {
      if (!current()) return;
      if (!entry && (records.length > Number(PAGE) || records.some((head, index) => BigInt(head.activation_id) <= BigInt(after)
        || index > 0 && BigInt(head.activation_id) <= BigInt(records[index - 1]!.activation_id)))) throw Error('Projection history page did not advance.');
      publish({ key, records, active: entry && after === '0' ? records.at(-1) : previous?.active });
    }).catch(error => {
      if (current()) publish({ key, active: previous?.active, records: previous?.records ?? [], error: String(error).slice(0, 512) });
    });
  }, [client, scope, facts.observation], facts.current, key);
  const active = facts.entry ? page?.active : facts.head;
  const resident = presentation.current?.scope === scope ? presentation.current : undefined;
  const displayed = facts.current ? page?.records ?? resident?.records.map(item => item.head) ?? [] : [];
  const records = new Map(displayed.map(head => [head.activation_id, head]));
  if (facts.current && !active) records.clear();
  if (facts.current && active && !records.has(active.activation_id)) records.set(active.activation_id, active);
  const markers = facts.current ? [...records.values()].map(head => ({ head,
    command: facts.receipt?.checkpoint_id === head.checkpoint_id || !!resident?.records.find(item => item.head.activation_id === head.activation_id && item.command) }))
    : retained?.keep ? presentation.current?.records ?? [] : [];
  if (retained?.keep && facts.current) presentation.current = { owner: retained.owner, scope, records: markers };
  const first = page?.records[0], last = page?.records.at(-1);
  const currentPage = facts.current && page?.key === key ? page : undefined;
  const busy = facts.current && (!!facts.head || !!facts.entry) && !currentPage;
  const canNavigate = !busy && !currentPage?.error;
  return {
    markers, busy, error: currentPage?.error,
    earlier: canNavigate && first && BigInt(first.activation_id) > 1n ? () => navigate({ scope, after: facts.entry ? String(BigInt(after) + PAGE) : (BigInt(first.activation_id) > PAGE + 1n ? BigInt(first.activation_id) - PAGE - 1n : 0n).toString() }) : undefined,
    later: canNavigate && last && active && BigInt(last.activation_id) < BigInt(active.activation_id) ? () => navigate({ scope, after: facts.entry ? String(BigInt(after) - PAGE) : last.activation_id }) : undefined,
    latest: () => { if (!busy) navigate(undefined); },
    retry: () => { if (currentPage?.error) setRetry(retry + 1); },
  };
}
