import { useEffect, useRef, useState } from 'react';
import { useReadSnapshot } from '../useReadSnapshot';
import type { TodoTask, RuntimeClientSnapshot } from '../../../../protocol/app-server/v103';
import { parseObservedValue } from '../../../../protocol/app-server/domain-observation';
import type { AppServerClient } from '../../client/app-server';
import type { SessionView } from '../../client/contracts';
import type { TraceFieldReader } from '../../client/trace';
import { queueRows, type InboundRow } from '../../bindings/composer-context';
import { CollectionView, readTraceCollection, readTraceValue } from '../../client/trace-content';

export function readerFor(client: AppServerClient, target: NonNullable<SessionView['target']>): TraceFieldReader {
  return {
    page: async (cut, domain, offset, current) => (await client.request({method:'conversation/checkpointPage',params:{target,agent_id:null,cut,domain,offset,limit:32}},'checkpoint_page',undefined,current)).page,
    value: async (cut, field, offset, current) => (await client.request({method:'conversation/checkpointValueRead',params:{target,agent_id:null,cut,...field,offset,max_bytes:65536}},'checkpoint_value_chunk',undefined,current)).chunk,
    content: async (_cut, ref, offset, current) => client.reads.readContent(target, undefined, ref, offset, current),
  };
}

/** Todo and Goal hydrate independently inside one native observation owner. */
export function useComposerContent(client: AppServerClient, view: SessionView | undefined) {
  const frontier = view?.checkpoint?.collections.find(frontier => frontier.domain === 'todos.todos');
  const goal = view?.snapshot?.goal?.current, todo = frontier && BigInt(frontier.total) > BigInt(frontier.loaded);
  const scope = JSON.stringify([view?.target, view?.attachmentObservation]);
  const todoIdentity = JSON.stringify([scope, frontier?.revision, frontier?.total]);
  const goalIdentity = JSON.stringify([scope, goal?.reference, goal?.objective_deferred, goal?.blocked_reason_deferred]);
  const latest = useRef({ todoIdentity, goalIdentity }); latest.current = { todoIdentity, goalIdentity };
  const [loadedGoal, setGoal] = useState<{ owner: AppServerClient; identity: string; scope: string; value?: NonNullable<RuntimeClientSnapshot['goal']>; error?: string }>();
  const todos = useReadSnapshot<{ identity: string; value?: TodoTask[]; error?: string }>((signal, publish, previous) => {
    const target = view?.target, cut = view?.checkpoint?.read_cut, admission = view?.attachmentObservation;
    if (!view || !target || !cut || !frontier || !view.snapshot?.todos) return;
    if (!todo) {
      publish({ identity: todoIdentity, value: view.snapshot.todos.todos ?? [] });
      return;
    }
    if (previous?.identity === todoIdentity && previous.value !== undefined && !previous.error) return;
    const current = () => !signal.aborted && latest.current.todoIdentity === todoIdentity && client.isAttachmentObservationCurrent(view.id, admission);
    const reader = readerFor(client, target);
    void (async () => {
      const items = await readTraceCollection(reader, cut, frontier, current), tasks: TodoTask[] = [];
      for (const item of items) {
        const value = item.deferred || item.value == null ? parseObservedValue((await readTraceValue(reader, cut, { domain: frontier.domain, item_offset: Number(item.offset), path: [] }, current)).text) : item.value;
        tasks.push(value as TodoTask);
      }
      if (current()) publish({ identity: todoIdentity, value: tasks });
    })().catch(error => { if (current()) publish({ identity: todoIdentity, value: previous?.value, error: String(error).slice(0, 512) }); });
  }, [client, scope], true, JSON.stringify([todoIdentity, todo]));
  useEffect(() => {
    const target = view?.target, cut = view?.checkpoint?.read_cut, admission = view?.attachmentObservation;
    if (!goal) { setGoal(undefined); return; }
    if (!view || !target || !cut) return;
    if (!goal.objective_deferred && !goal.blocked_reason_deferred) {
      setGoal({ owner: client, identity: goalIdentity, scope, value: { current: goal } });
      return;
    }
    let mounted = true;
    const current = () => mounted && latest.current.goalIdentity === goalIdentity && client.isAttachmentObservationCurrent(view.id, admission);
    const reader = readerFor(client, target);
    void (async () => {
      const original = { ...goal };
      if (goal.objective_deferred) { original.objective = await client.goalObjective(view.id, goal.reference); original.objective_deferred = false; }
      if (goal.blocked_reason_deferred) {
        const value = await readTraceValue(reader, cut, { domain: 'goal', item_offset: 0, path: ['current', 'blocked_reason'] }, current);
        const reason: unknown = value.representation === 'utf8_text' ? value.text : parseObservedValue(value.text);
        if (typeof reason !== 'string' && reason !== null) throw Error('Original Goal reason is unavailable.');
        original.blocked_reason = reason; original.blocked_reason_deferred = false;
      }
      if (current()) setGoal({ owner: client, identity: goalIdentity, scope, value: { current: original } });
    })().catch(error => { if (current()) setGoal(previous => ({ owner: client, identity: goalIdentity, scope,
      value: previous?.owner === client && previous.scope === scope && previous.value?.current?.reference.id === goal.reference.id ? previous.value : undefined,
      error: String(error).slice(0, 512) })); });
    return () => { mounted = false; };
  }, [client, goalIdentity]);
  const retainedTodos = todo ? todos?.value : undefined;
  const currentTodos = todos?.identity === todoIdentity ? todos : undefined;
  const currentGoal = loadedGoal?.owner === client && loadedGoal.identity === goalIdentity ? loadedGoal : undefined;
  // Retain the whole Goal, including its matching CAS reference: never attach
  // a newer mutation token to objective text the user has not seen yet.
  const displayedGoal = goal && goal.phase !== 'complete' && (goal.objective_deferred || goal.blocked_reason_deferred)
    && loadedGoal?.owner === client && loadedGoal.scope === scope && loadedGoal.value?.current?.reference.id === goal.reference.id ? loadedGoal.value : undefined;
  return {
    snapshot: view?.snapshot && (retainedTodos || displayedGoal) ? { ...view.snapshot,
      ...(retainedTodos && view.snapshot.todos ? { todos: { ...view.snapshot.todos, todos: retainedTodos } } : {}),
      ...(displayedGoal ? { goal: displayedGoal } : {}),
    } : view?.snapshot,
    // Like Harness's whole-value projection, keep a complete displayed list
    // ready during refresh; only an initial deferred read needs Loading.
    todoLoaded: retainedTodos !== undefined || currentTodos?.value !== undefined && !currentTodos.error,
    error: currentTodos?.error ?? currentGoal?.error,
  };
}


export function useFollowups(client: AppServerClient, view?: SessionView) {
  const inbound = view?.snapshot?.inbound;
  const head = inbound?.followups ?? [];
  const total = inbound?.followup_total ?? '0';
  const cut = view?.checkpoint?.read_cut, target = view?.target, admission = view?.attachmentObservation;
  const [request, setRequest] = useState<{ owner: typeof inbound; offset: number; attempt: number }>();
  type Page = { extra: InboundRow[]; attempt: number; error?: string };
  const reading = !!request && request.owner === inbound;
  const page = useReadSnapshot<Page>((signal, publish, previous) => {
    if (!request || !target || !cut || !view || previous?.attempt === request.attempt) return;
    const current = () => !signal.aborted && client.isAttachmentObservationCurrent(view.id, admission);
    const extra = previous?.extra ?? [];
    if (request.offset !== head.length + extra.length) return;
    const collection = { domain: 'inbound.followups', total };
    void readTraceCollection(readerFor(client, target), cut, collection, current, undefined, request.offset, new CollectionView())
      .then(items => {
        const rows = items.map(item => {
          const row = item.value as InboundRow;
          if (!row?.message || row.message.kind !== 'queued_message' || row.message.id !== item.identity) throw Error('Invalid Followup page.');
          return { ...row, deferred: item.deferred || row.deferred };
        });
        if (!current()) return;
        client.observeFollowups(view, rows);
        publish({ extra: [...extra, ...rows], attempt: request.attempt });
      }).catch(error => {
        if (current()) publish({ extra, attempt: request.attempt, error: String(error).slice(0, 512) });
      });
  }, [client, target, admission, inbound, cut?.source_cut?.read.mutation_revision], reading, String(request?.attempt));
  const offset = head.length + (page?.extra.length ?? 0);
  const rows = queueRows(view?.snapshot, page?.extra);
  const remaining = Number(total) - offset;
  return {
    rows, remaining, pageError: page?.error,
    loadingMore: reading && request?.attempt !== page?.attempt && request?.offset === offset,
    loadMore: remaining > 0 && target && cut ? () => setRequest({ owner: inbound, offset, attempt: (request?.attempt ?? 0) + 1 }) : undefined,
  };
}
