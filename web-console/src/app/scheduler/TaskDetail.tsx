/* Copyright (c) 2026 DeepSeek. MIT. Harness task detail layout adapted to native reads; see PROVENANCE.md. */
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { ChevronRightIcon, Link2Icon, MoreHorizontalIcon, XIcon } from 'lucide-react';
import type { ScheduleValue } from '../../../../protocol/app-server/v91';
import type { AppServerClient } from '../../client/app-server';
import { SessionPicker } from './TimingEditor';
import { Button } from '@/components/ui/button';
import { Tabs, TabsList, TabsPanel, TabsTab } from '@/components/ui/tabs';
import { Menu } from '../../presentation/primitives/Menu';
import { Modal } from '../../presentation/primitives/Modal';
import { Tooltip } from '../../presentation/primitives/Tooltip';
import { IconTrashOutline16 } from '../../presentation/primitives/icons';
import { taskKey, taskRef, targetSession, type TaskRef, type TaskScope, useTaskCatalog, TaskChangeError } from './model';
import { useTaskCopy } from './copy';
import { TaskRule } from './TaskRule';
import { TaskRuns } from './TaskRuns';
import { taskManagerCss } from './taskManagerCss';
import { schedCss } from './schedCss';

export function TaskTabTitle({ client, identity, fallback }: { client: AppServerClient; identity: string; fallback: string }) {
  const { records } = useTaskCatalog(client);
  return <>{records.find(record => taskKey(taskRef(record)) === identity)?.title ?? fallback}</>;
}

export function TaskDeleteDialog({ client, record, scope, close, deleted }: {
  client: AppServerClient; record: ScheduleValue; scope: TaskScope; close: () => void; deleted?: () => void;
}) {
  const { model, connected } = useTaskCatalog(client), t = useTaskCopy();
  const [busy, setBusy] = useState(false), [failure, setFailure] = useState<'failed' | 'conflict' | 'uncertain'>();
  const mounted = useRef(true);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  const remove = async () => {
    if (busy || !connected) return;
    setBusy(true); setFailure(undefined);
    try {
      await model.change(scope, { type: 'edit', action: 'delete', id: record.id, revision: record.revision });
      if (mounted.current) { deleted?.(); close(); }
    } catch (cause) {
      if (mounted.current) setFailure(cause instanceof TaskChangeError && cause.kind !== 'invalid' ? cause.kind : 'failed');
    } finally { if (mounted.current) setBusy(false); }
  };
  return <Modal open title={t('delete.confirm')} closeLabel={t('action.cancel')} description={t('delete.explanation')} onClose={close}
    className={taskManagerCss.confirmDialog} footer={<div data-coss-surface="" className={taskManagerCss.confirmActions}><Button variant="outline" size="coss-sm" onClick={close}>{t('action.cancel')}</Button>
      <Button variant="destructive" size="coss-sm" disabled={!connected || busy} onClick={() => void remove()}>{t(busy ? 'delete.pending' : 'action.delete')}</Button></div>}>
    <div data-coss-surface="" className="px-6 flex flex-col gap-2">
      <p className="m-0 text-sm font-medium text-foreground">{record.title}</p>
      {failure && <p role="alert" className="m-0 text-xs text-destructive-foreground">{t(failure === 'conflict' ? 'edit.conflict' : failure === 'uncertain' ? 'edit.uncertain' : 'delete.failed')}</p>}
    </div>
  </Modal>;
}
export function TaskDetail({ client, task, title, close, openSession, sessionId }: {
  client: AppServerClient; task: TaskRef; title?: string; close?: () => void; openSession?: (id: string) => void; sessionId?: string;
}) {
  const t = useTaskCopy();
  const { model, records, sessions, connected, loading: catalogLoading, issue, uncertain } = useTaskCatalog(client, true);
  const key = taskKey(task);
  const unresolved = uncertain.has(key);
  const record = records.find(row => row.id === key);
  const [selected, select] = useState(sessionId);
  const context = sessions.get(selected ?? sessions.keys().next().value ?? '');
  const scope = context && { session_id: context.id, node_id: context.active_node };
  const [tab, setTab] = useState<'rule' | 'records'>('rule'), [menu, setMenu] = useState(false);
  const [changing, setChanging] = useState(false);
  const [retryFailure, setRetryFailure] = useState<'conflict' | 'uncertain' | 'invalid'>();
  const [deleting, setDeleting] = useState<{ record: ScheduleValue; scope: TaskScope }>();
  const aside = useRef<HTMLElement>(null);
  useLayoutEffect(() => { aside.current?.focus(); }, [key]);
  const session = record && sessions.get(targetSession(record) ?? '');
  const sessionName = session?.name ?? session?.generated_title?.text ?? session?.preview ?? session?.id;
  const toggle = async () => {
    if (!record || !scope || changing) return;
    setMenu(false); setChanging(true); setRetryFailure(undefined);
    try { await model.change(scope, { type: 'edit', action: 'update', id: task.id, revision: record.revision, active: record.status !== 'active' }); }
    catch (cause) { setRetryFailure(cause instanceof TaskChangeError && cause.kind !== 'failed' ? cause.kind : 'invalid'); }
    finally { setChanging(false); }
  };
  const retry = async () => {
    if (!connected || changing) return;
    setChanging(true); setRetryFailure(undefined);
    try { const result = await model.retry(task); if (result.status === 'deleted') close?.(); }
    catch (cause) { setRetryFailure(cause instanceof TaskChangeError && cause.kind !== 'failed' ? cause.kind : 'invalid'); }
    finally { setChanging(false); }
  };
  return <aside ref={aside} className={taskManagerCss.detail} tabIndex={-1} aria-label={t('detail.label')} data-task-detail data-coss-surface="">
    <Tabs value={tab} onValueChange={next => setTab(next as 'rule' | 'records')} className="flex flex-1 flex-col min-h-0 gap-0">
      <div className={taskManagerCss.detailTabsBar}>
        <TabsList activateOnFocus variant="underline" size="sm" aria-label={t('detail.tabs')}
          onKeyDown={event => {
            if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
            if (!['ArrowRight', 'ArrowLeft', 'Home', 'End'].includes(event.key)) return;
            event.preventDefault();
            const next = event.key === 'Home' ? 'rule' : event.key === 'End' ? 'records' : tab === 'rule' ? 'records' : 'rule';
            setTab(next);
            event.currentTarget.querySelector<HTMLElement>(`[data-task-tab="${next}"]`)?.focus();
          }}>
          <TabsTab value="rule" data-task-tab="rule">{t('detail.rule')}</TabsTab>
          <TabsTab value="records" data-task-tab="records">{t('records.title')}</TabsTab>
        </TabsList>
        <div className={taskManagerCss.detailActions}>
          {openSession && session && <Tooltip label={session ? t('scope.original') + ' · ' + sessionName : t('scope.unavailable')}>
            <Button variant="ghost" size="icon-sm" aria-label={t('scope.original')} disabled={!connected || !session} onClick={() => openSession(session.id)}><Link2Icon className="size-4 text-muted-foreground" aria-hidden="true" /></Button>
          </Tooltip>}
          <Menu open={menu} onClose={() => setMenu(false)} align="end" items={[
            { id: 'toggle', label: t(record?.status === 'active' ? 'action.pause' : 'action.resume'), disabled: !connected || !record || !scope || record.status === 'ended' || changing || unresolved },
            { id: 'delete', label: t('action.delete'), icon: <IconTrashOutline16/>, danger: true, disabled: !connected || !record || !scope || changing || unresolved },
          ]} onSelect={id => { setMenu(false); if (id === 'delete' && record && scope) setDeleting({ record, scope }); else void toggle(); }}
            anchor={<Button variant="ghost" size="icon-sm" aria-label={t('detail.more')} aria-haspopup="menu" aria-expanded={menu} onClick={() => setMenu(!menu)}><MoreHorizontalIcon className="size-4 text-muted-foreground" aria-hidden="true" /></Button>}/>
          {close && <Button variant="ghost" size="icon-sm" aria-label={t('detail.close')} onClick={close}><XIcon className="size-4 text-muted-foreground" aria-hidden="true" /></Button>}
        </div>
      </div>
      <div className={taskManagerCss.detailScroll}>
        {!connected && <p className={taskManagerCss.detailNotice} role="status">{t('connection.disconnected')}</p>}
        {unresolved && <section className={taskManagerCss.notice} role="alert"><p className="m-0 flex-1">{t('edit.uncertain')}</p>
          <Button variant="outline" size="coss-sm" disabled={!connected || changing} onClick={() => void retry()}>{t(changing ? 'action.saving' : 'edit.retry-previous')}</Button>
        </section>}
        {retryFailure && !(unresolved && retryFailure === 'uncertain') && <p role="alert" className={taskManagerCss.detailNotice}>{t(retryFailure === 'conflict' ? 'edit.conflict' : retryFailure === 'uncertain' ? 'edit.uncertain' : 'edit.invalid')}</p>}
        {catalogLoading && !record && <p role="status">{t('list.loading')}</p>}
        {issue && <div className={taskManagerCss.notice} role="alert"><p className="m-0 flex-1">{t('list.error')}</p><Button variant="outline" size="coss-sm" onClick={() => void model.refresh()}>{t('action.retry')}</Button></div>}
        {!catalogLoading && !record && !issue && <div className={taskManagerCss.empty}><h2 className={taskManagerCss.emptyTitle}>{title}</h2><p className="m-0">{t('list.no-task')}</p></div>}
        {record && <>
          <TabsPanel value="rule" keepMounted>
            <SessionPicker sessions={sessions} selected={context?.id} change={select} disabled={!connected || changing || unresolved}/>
            <TaskRule record={record} model={model} connected={connected && !unresolved && !changing} scope={scope}/>
            <details className={schedCss.technical}>
              <summary className={schedCss.technicalSummary}>
                <ChevronRightIcon className="size-3.5 transition-transform group-open:rotate-90" aria-hidden="true" />
                {t('records.details')}
              </summary>
              <dl className={schedCss.technicalList}>
                <dt>{t('task.identifier')}</dt><dd className={schedCss.technicalValue}>{record.id}</dd>
                <dt>{t('task.revision')}</dt><dd className={schedCss.technicalValue}>{record.revision}</dd>
                <dt>{t('task.updated')}</dt><dd className={schedCss.technicalValue}>{record.updatedAt}</dd>
              </dl>
            </details>
          </TabsPanel>
          <TabsPanel value="records">
            <TaskRuns record={record}/>
          </TabsPanel>
        </>}
      </div>
    </Tabs>
    {deleting && <TaskDeleteDialog client={client} record={deleting.record} scope={deleting.scope} close={() => setDeleting(undefined)} deleted={close}/>}
  </aside>;
}
