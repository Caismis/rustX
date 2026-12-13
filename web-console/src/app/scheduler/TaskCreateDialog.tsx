import { useCallback, useId, useState, useSyncExternalStore } from 'react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import type { AppServerClient } from '../../client/app-server';
import { Modal } from '../../presentation/primitives/Modal';
import { useTaskCopy } from './copy';
import type { TaskCreation } from './creation';
import { prepare, type TaskDraft } from './editor';
import { useTaskCatalog, type TaskRef } from './model';
import { defaultRule } from './timing';
import { SessionPicker, TaskFields } from './TimingEditor';

const initial = (): TaskDraft => ({ title: '', content: '', kind: 'prompt', workflowId: '', target: 'new_once', rrule: defaultRule() });
export function TaskCreateDialog({ client, creation, open, close, created, sessionId }: {
  client: AppServerClient; creation: TaskCreation; sessionId?: string;
  open: boolean; close: () => void; created: (task: TaskRef, title: string) => void;
}) {
  const t = useTaskCopy(), id = useId();
  const { connected, sessions } = useTaskCatalog(client);
  const [draft, setDraft] = useState(() => creation.getSnapshot().operation?.draft ?? initial());
  const subscribe = useCallback((notify: () => void) => {
    if (!open) return creation.subscribe(notify);
    // A receipt can arrive while the dialog is closed or the route is unmounted.
    const onChange = () => {
      const { receipt } = creation.getSnapshot();
      if (!receipt) return notify();
      creation.reset(); setDraft(initial());
      created({ id: receipt.id }, receipt.title);
    };
    const unsubscribe = creation.subscribe(onChange);
    if (creation.getSnapshot().receipt) onChange();
    return unsubscribe;
  }, [creation, open, created]);
  const state = useSyncExternalStore(subscribe, creation.getSnapshot);
  const [selected, select] = useState(state.operation?.scope.session_id ?? sessionId);
  const session = sessions.get(selected ?? sessionId ?? sessions.keys().next().value ?? '');
  const pending = state.phase === 'pending', retry = state.phase === 'uncertain', locked = pending || retry;
  const prepared = prepare(draft);
  const submit = () => {
    if (!connected || pending) return;
    if (retry) void creation.retry();
    else if (session) void creation.submit({ session_id: session.id, node_id: session.active_node }, draft);
  };
  return <Modal open={open} onClose={close} title={t('create.title')} closeLabel={t('create.close')} className="w-[min(620px,100%)] gap-4"
    footer={<div data-coss-surface="" className="flex items-center gap-2">
      <Button variant="outline" type="button" size="coss-sm" onClick={close}>{t('action.cancel')}</Button>
      <Button type="button" size="coss-sm" disabled={!connected || pending || !retry && (!session || 'error' in prepared)} onClick={submit}>{t(pending ? 'create.pending' : retry ? 'create.retry' : 'create.confirm')}</Button>
    </div>}>
    <div data-coss-surface="" className="flex flex-col gap-3 min-w-0 text-sm">
      <label htmlFor={id}>{t('create.name')}</label>
      <Input id={id} type="text" data-modal-autofocus="" value={draft.title} disabled={locked} onChange={event => setDraft({ ...draft, title: event.target.value })}/>
      <SessionPicker sessions={sessions} selected={state.operation?.scope.session_id ?? session?.id} change={select} disabled={locked}/>
      <TaskFields draft={draft} disabled={locked} change={change => setDraft({ ...draft, ...change })}/>
      {!connected && <p role="status">{t('connection.disconnected')}</p>}
      {'error' in prepared && draft.title.trim() && <p role="status">{t(prepared.error)}</p>}
      {state.error && <p role="alert" className="text-destructive-foreground wrap-anywhere">{t(state.error)} {state.reason}</p>}
    </div>
  </Modal>;
}
