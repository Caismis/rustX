/* Copyright (c) 2026 DeepSeek. MIT. Harness task detail layout adapted to native reads; see PROVENANCE.md. */
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { ChevronRightIcon, Link2Icon, MoreHorizontalIcon, XIcon } from 'lucide-react';
import type { ScheduleHeader, ScheduleSnapshot } from '../../../../protocol/app-server/v88';
import type { AppServerClient } from '../../client/app-server';
import { useClientSelector, sameValue } from '../../client/selectors';
import { Button } from '@/components/ui/button';
import { Tabs, TabsList, TabsPanel, TabsTab } from '@/components/ui/tabs';
import { Menu } from '../../presentation/primitives/Menu';
import { Modal } from '../../presentation/primitives/Modal';
import { Tooltip } from '../../presentation/primitives/Tooltip';
import { IconTrashOutline16 } from '../../presentation/primitives/icons';
import { taskKey, taskRef, type TaskRef, useTaskCatalog, TaskChangeError } from './model';
import { useTaskCopy } from './copy';
import { TaskRule } from './TaskRule';
import { TaskRuns } from './TaskRuns';
import { taskManagerCss } from './taskManagerCss';
import { schedCss } from './schedCss';

export function TaskTabTitle({ client, identity, fallback }: { client: AppServerClient; identity: string; fallback: string }) {
  const { records } = useTaskCatalog(client);
  return <>{records.find(record => taskKey(taskRef(record)) === identity)?.title ?? fallback}</>;
}

export function TaskDeleteDialog({ client, record, close, deleted }: {
  client: AppServerClient; record: ScheduleHeader; close: () => void; deleted?: () => void;
}) {
  const { model, connected } = useTaskCatalog(client), t = useTaskCopy();
  const [busy, setBusy] = useState(false), [failure, setFailure] = useState<'failed' | 'conflict' | 'uncertain'>();
  const mounted = useRef(true);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  const remove = async () => {
    if (busy || !connected) return;
    setBusy(true); setFailure(undefined);
    try {
      await model.change(taskRef(record), { type: 'delete', id: record.id, expected_revision: record.revision });
      if (mounted.current) { deleted?.(); close(); }
    } catch (cause) {
      if (mounted.current) setFailure(cause instanceof TaskChangeError && cause.kind !== 'invalid' ? cause.kind : 'failed');
    } finally { if (mounted.current) setBusy(false); }
  };
  return <Modal open title={t('delete.confirm')} closeLabel={t('action.cancel')} description={t('delete.explanation')} onClose={close}
    rootClassName="z-[1250]"
    className={taskManagerCss.confirmDialog} footer={<div data-coss-surface="" className={taskManagerCss.confirmActions}><Button variant="outline" size="coss-sm" onClick={close}>{t('action.cancel')}</Button>
      <Button variant="destructive" size="coss-sm" disabled={!connected || busy} onClick={() => void remove()}>{t(busy ? 'delete.pending' : 'action.delete')}</Button></div>}>
    <div data-coss-surface="" className="px-6 flex flex-col gap-2">
      <p className="m-0 text-sm font-medium text-foreground">{record.title}</p>
      {failure && <p role="alert" className="m-0 text-xs text-destructive-foreground">{t(failure === 'conflict' ? 'edit.conflict' : failure === 'uncertain' ? 'edit.uncertain' : 'delete.failed')}</p>}
    </div>
  </Modal>;
}
export function TaskDetail({ client, task, title, close, openSession }: {
  client: AppServerClient; task: TaskRef; title?: string; close?: () => void; openSession?: (ref: TaskRef) => void;
}) {
  const t = useTaskCopy();
  const { model, records, sessions, connected, loading: catalogLoading, issue, uncertain } = useTaskCatalog(client);
  const connection = useClientSelector(client, state => ({ generation: state.generation, authorityId: state.authorityId }), sameValue);
  const key = taskKey(task);
  const unresolved = uncertain.has(key);
  useEffect(() => model.watchNode(task), [model, key]);
  const record = records.find(row => taskKey(taskRef(row)) === key);
  const [body, setBody] = useState<{ key: string; authorityId?: string; generation: number; value?: ScheduleSnapshot }>();
  const [tab, setTab] = useState<'rule' | 'records'>('rule'), [menu, setMenu] = useState(false);
  const [loading, setLoading] = useState(false), [failure, setFailure] = useState(false), [changing, setChanging] = useState(false);
  const [retryFailure, setRetryFailure] = useState<'conflict' | 'uncertain' | 'invalid'>();
  const [deleting, setDeleting] = useState<ScheduleHeader>();
  const aside = useRef<HTMLElement>(null), request = useRef({});
  const authority = JSON.stringify([key, connection.generation, connection.authorityId]);
  const loaded = body?.key === key && (!connection.authorityId || body.authorityId === connection.authorityId) ? body.value : undefined;
  const verified = connected && body?.generation === connection.generation && body?.authorityId === connection.authorityId && loaded?.revision === record?.revision;
  const reload = async () => {
    const owner = {}; request.current = owner;
    setLoading(true); setFailure(false);
    try { const value = await model.get(task, () => request.current === owner); if (request.current === owner) setBody({ key, authorityId: connection.authorityId, generation: connection.generation, value }); }
    catch { if (request.current === owner) setFailure(true); }
    finally { if (request.current === owner) setLoading(false); }
  };
  useEffect(() => { if (connected && record) void reload(); return () => { request.current = {}; }; }, [authority, record?.revision, connected]);
  useLayoutEffect(() => { aside.current?.focus(); }, [key]);
  const session = sessions.get(task.session_id);
  const sessionName = session?.name ?? session?.generated_title?.text ?? session?.preview ?? task.session_id;
  const toggle = async () => {
    if (!record || changing) return;
    setMenu(false); setChanging(true);
    try { await model.change(task, { type: 'set_enabled', id: task.id, expected_revision: record.revision, enabled: record.state !== 'enabled' }); await reload(); }
    catch { setFailure(true); }
    finally { setChanging(false); }
  };
  const retry = async () => {
    if (!connected || changing) return;
    setChanging(true); setRetryFailure(undefined);
    try { await model.retry(task); await reload(); }
    catch (cause) { setRetryFailure(cause instanceof TaskChangeError && cause.kind === 'conflict' ? 'conflict' : cause instanceof TaskChangeError && cause.kind === 'uncertain' ? 'uncertain' : 'invalid'); }
    finally { setChanging(false); }
  };
  const row = loaded && record;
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
          {openSession && <Tooltip label={session ? t('scope.original') + ' · ' + sessionName : t('scope.unavailable')}>
            <Button variant="ghost" size="icon-sm" aria-label={t('scope.original')} disabled={!connected || !session} onClick={() => openSession(task)}><Link2Icon className="size-4 text-muted-foreground" aria-hidden="true" /></Button>
          </Tooltip>}
          <Menu open={menu} onClose={() => setMenu(false)} align="end" items={[
            { id: 'toggle', label: t(record?.state === 'enabled' ? 'action.pause' : 'action.resume'), disabled: !connected || !record || record.state === 'completed' || changing || unresolved },
            { id: 'delete', label: t('action.delete'), icon: <IconTrashOutline16/>, danger: true, disabled: !connected || !record || unresolved },
          ]} onSelect={id => { setMenu(false); if (id === 'delete' && record) setDeleting(record); else void toggle(); }}
            anchor={<Button variant="ghost" size="icon-sm" aria-label={t('detail.more')} aria-haspopup="menu" aria-expanded={menu} onClick={() => setMenu(!menu)}><MoreHorizontalIcon className="size-4 text-muted-foreground" aria-hidden="true" /></Button>}/>
          {close && <Button variant="ghost" size="icon-sm" aria-label={t('detail.close')} onClick={close}><XIcon className="size-4 text-muted-foreground" aria-hidden="true" /></Button>}
        </div>
      </div>
      <div className={taskManagerCss.detailScroll}>
        {!connected && <p className={taskManagerCss.detailNotice} role="status">{t('connection.disconnected')}</p>}
        {unresolved && <section className={taskManagerCss.notice} role="alert"><p className="m-0 flex-1">{t('edit.uncertain')}</p>
          <Button variant="outline" size="coss-sm" disabled={!connected || changing} onClick={() => void retry()}>{t(changing ? 'action.saving' : 'edit.retry-previous')}</Button>
        </section>}
        {retryFailure && <p role="alert" className={taskManagerCss.detailNotice}>{t(retryFailure === 'conflict' ? 'edit.conflict' : retryFailure === 'uncertain' ? 'edit.uncertain' : 'edit.invalid')}</p>}
        {connected && loaded && record && loaded.revision !== record.revision && <p className={taskManagerCss.detailNotice} role="status">{t('list.refreshing')} <Button variant="outline" size="coss-sm" onClick={() => void reload()}>{t('action.retry')}</Button></p>}
        {(loading || catalogLoading) && !loaded && <div className={taskManagerCss.empty}><p role="status" className="m-0">{t('list.loading')}</p></div>}
        {(failure || issue && !record) && <div className={taskManagerCss.notice} role="alert"><p className="m-0 flex-1">{t('list.error')}</p><Button variant="outline" size="coss-sm" onClick={() => { void model.refreshNode(task); if (record) void reload(); }}>{t('action.retry')}</Button></div>}
        {!loading && !catalogLoading && (!loaded || !record) && !failure && !issue && <div className={taskManagerCss.empty}><h2 className={taskManagerCss.emptyTitle}>{title}</h2><p className="m-0">{t('list.no-task')}</p></div>}
        {row && <>
          <TabsPanel value="rule" keepMounted>
            <TaskRule value={loaded} record={record} model={model} connected={verified && !unresolved && !changing} reload={reload}/>
            <details className={schedCss.technical}>
              <summary className={schedCss.technicalSummary}>
                <ChevronRightIcon className="size-3.5 transition-transform group-open:rotate-90" aria-hidden="true" />
                {t('records.details')}
              </summary>
              <dl className={schedCss.technicalList}>
                <dt>{t('task.identifier')}</dt><dd className={schedCss.technicalValue}>{record.id.ordinal}</dd>
                <dt>{t('scope.original')}</dt><dd className={schedCss.technicalValue}>{task.session_id}</dd>
                <dt>{t('scope.node')}</dt><dd className={schedCss.technicalValue}>{task.node_id}</dd>
              </dl>
              {record.last_failure && <p className="mt-2 mb-0 text-destructive-foreground">{record.last_failure}</p>}
            </details>
          </TabsPanel>
          <TabsPanel value="records">
            <TaskRuns record={record} model={model} connected={connected} generation={connection.generation}/>
          </TabsPanel>
        </>}
      </div>
    </Tabs>
    {deleting && <TaskDeleteDialog client={client} record={deleting} close={() => setDeleting(undefined)} deleted={close}/>}
  </aside>;
}
