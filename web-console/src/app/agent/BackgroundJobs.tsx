/* Copyright (c) 2026 DeepSeek. MIT. Adapted from ui-jobs JobsSection.tsx; see PROVENANCE.md. */
import { ListFilter, List, Eraser } from 'lucide-react';
import type { ReactNode } from 'react';
import { useReadSnapshot } from '../useReadSnapshot';
import { readFreshCut } from '../../client/trace-content';
import { retainJobProgress } from '../../client/job-observation';
import { useCallback, useEffect, useState, useSyncExternalStore } from 'react';
import type { RuntimeClientJob, RuntimeClientJobPage, TraceRecord, TraceTiming } from '../../../../protocol/app-server/v106';
import type { AppServerClient } from '../../client/app-server';
import { useClientSelector } from '../../client/selectors';
import { useTranslation } from '../../locale/react';
import { IconChevronDownOutline14, IconChevronUpOutline14 } from '../../presentation/primitives/icons';
import { HoverCardGroup } from '../../presentation/primitives/HoverCard';
import { BackgroundJobItem } from './BackgroundJobItem';
import { useJobsSessionStore, type PendingStops } from './jobs-store';
import { jobActive } from './job-state';
import { toggleElementId } from './session-panel-state';
import { backgroundJobsCss } from './backgroundJobsCss';

const NO_JOBS: RuntimeClientJob[] = [];
const FOLD_THRESHOLD = 10;
const FOLD_LIMIT = 4;
const KILL_ARM_MS = 4000;

function useJobClock(interval: number) {
  return useReadSnapshot<number>((signal, publish) => {
    publish(Date.now());
    const timer = setInterval(() => publish(Date.now()), interval);
    signal.addEventListener('abort', () => clearInterval(timer), { once: true });
  }, [], interval > 0, interval);
}

/** Blue indicator dot on the Session panel toggle when jobs run while closed. */
export function JobsRunningIndicator({ client, sessionId, panelShown }: {
  client: AppServerClient;
  sessionId: string;
  panelShown: boolean;
}) {
  const tx = useTranslation();
  const running = useClientSelector(
    client,
    state => client.isAttachmentControlCurrent(sessionId, state.views[sessionId]?.attachmentObservation)
      ? (state.views[sessionId]?.jobPreview ?? NO_JOBS).filter(jobActive).length : 0,
  );
  if (panelShown || running === 0) return null;
  return (
    <span className={backgroundJobsCss.runningIndicator} data-jobs-running="">
      <span className={backgroundJobsCss.visuallyHidden}>
        {tx('common:activity.jobs-running', { count: running })}
      </span>
    </span>
  );
}

/** Background jobs section mounted inside SessionPanel while the panel shows. */
export function BackgroundJobs({ client, sessionId }: { client: AppServerClient; sessionId: string }) {
  const jobs = useClientSelector(client, state => state.views[sessionId]?.jobPreview) ?? NO_JOBS;
  const target = useClientSelector(client, state => state.views[sessionId]?.target);
  const total = useClientSelector(client, state => state.views[sessionId]?.checkpoint?.read_cut.collection_cuts.jobs?.total);
  const generation = useClientSelector(client, state => state.generation);
  const needsHead = useClientSelector(client, state => {
    const view = state.views[sessionId];
    return !!view?.snapshot?.jobs?.length && client.isAttachmentControlCurrent(sessionId, view.attachmentObservation) && !view.trace?.page.records.length
      && !!view.checkpoint?.collections.some(row => row.domain === 'trace.records' && row.next_offset != null);
  });
  const subscribe = useCallback((listener: () => void) => {
    const unsubscribe = client.subscribe(listener);
    if (needsHead) void client.loadInitialTrace(sessionId).catch(() => {});
    return unsubscribe;
  }, [client, sessionId, needsHead]);
  const records = useSyncExternalStore(subscribe, () => client.getSnapshot().views[sessionId]?.trace?.page.records);
  const storeKey = `${generation}:${sessionId}:${target?.conversation_id ?? ''}`;
  return <JobBrowser key={`${storeKey}:${target?.runtime_incarnation}:${target?.attachment_id}`} client={client} sessionId={sessionId} storeKey={storeKey}
    preview={jobs} total={total} records={records}/>;
}

function JobBrowser({ client, sessionId, storeKey, preview, total, records }: {
  client: AppServerClient; sessionId: string; storeKey: string;
  preview: readonly RuntimeClientJob[]; total?: number; records?: readonly TraceRecord[];
}) {
  const tx = useTranslation();
  const [listing, setListing] = useState<{ page: RuntimeClientJobPage; activeOnly: boolean }>();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string>();
  const proof = useClientSelector(client, state => state.views[sessionId]?.attachmentObservation);
  const current = () => client.isAttachmentObservationCurrent(sessionId, proof);
  async function load(activeOnly: boolean, cursor?: string) {
    if (pending || !current()) return;
    setPending(true);
    setError(undefined);
    try {
      const { page } = await readFreshCut(current, retry => client.request({ method: 'job/list', params: {
        target: client.target(sessionId), active_only: activeOnly, ...(cursor && !retry ? { cursor } : {}),
      } }, 'job_page', undefined, current));
      client.observeJobRows(sessionId, page.jobs, current);
      if (current()) setListing(previous => ({
        page: previous ? { ...page, jobs: retainJobProgress(page.jobs, previous.page.jobs) } : page, activeOnly,
      }));
    } catch (cause) {
      if (current()) setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setPending(false);
    }
  }
  const following = useClientSelector(client, state => client.isAttachmentControlCurrent(sessionId, state.views[sessionId]?.attachmentObservation));
  if (!listing && !preview.length && !total) return null;
  const disabled = pending || !current();
  const page = listing?.page;
  const jobs = page ? retainJobProgress(page.jobs, preview) : preview;
  const actions = <>
    <button type="button" className={backgroundJobsCss.action} title={tx('common:activity.jobs-all')} aria-label={tx('common:activity.jobs-all')} disabled={disabled} onClick={() => void load(false)}><List size={14}/></button>
    <button type="button" className={backgroundJobsCss.action} title={tx('common:activity.jobs-browse-active')} aria-label={tx('common:activity.jobs-browse-active')} disabled={disabled} onClick={() => void load(true)}><ListFilter size={14}/></button>
  </>;
  return <BackgroundJobsSection following={following} jobs={jobs} paged={!!page} records={records} client={client} sessionId={sessionId} storeKey={storeKey}
    actions={actions} total={page ? Number(page.matched) : total}>
    {listing && page && <>
      <p role="status" className={backgroundJobsCss.notice}>{tx(listing.activeOnly ? 'common:activity.jobs-active-page' : 'common:activity.jobs-page', { count: page.returned, total: page.matched })}</p>
      <div className="flex gap-2">
        {page.next_cursor && <button type="button" className={backgroundJobsCss.sectionClear} disabled={disabled}
          onClick={() => void load(listing.activeOnly, page.next_cursor!)}>{tx('common:activity.jobs-next')}</button>}
        <button type="button" className={backgroundJobsCss.sectionClear} disabled={pending}
          onClick={() => { setListing(undefined); setError(undefined); }}>{tx('common:activity.jobs-preview')}</button>
      </div>
    </>}
    {error && <p role="alert" className={backgroundJobsCss.noticeError}>{error}</p>}
    {!following && jobs.some(jobActive) && <p role="status" className={backgroundJobsCss.notice}>{tx('common:session-product.observation-unavailable')}</p>}
  </BackgroundJobsSection>;
}

export function BackgroundJobsSection({ jobs, following = true, paged = false, records, client, sessionId, storeKey, actions, total, children }: {
  actions?: ReactNode;
  total?: number;
  children?: ReactNode;
  jobs: readonly RuntimeClientJob[];
  following?: boolean;
  paged?: boolean;
  records?: readonly TraceRecord[];
  client?: AppServerClient;
  sessionId?: string;
  storeKey?: string;
}) {
  const tx = useTranslation();
  const [localCollapsed, setLocalCollapsed] = useState(false);
  const [localUnfolded, setLocalUnfolded] = useState(false);
  const [localCleared, setLocalCleared] = useState<ReadonlySet<string>>(new Set());
  const [localStops, setLocalStops] = useState<PendingStops>(new Map());
  const store = useJobsSessionStore(client, storeKey);
  const persisted = !!(client && storeKey);
  const collapsed = persisted ? store.state.collapsed : localCollapsed;
  const unfolded = persisted ? store.state.unfolded : localUnfolded;
  const cleared = persisted ? store.state.cleared : localCleared;
  const pendingStops = persisted ? store.state.pendingStops : localStops;
  const setPendingStops = persisted ? store.setPendingStops : setLocalStops;

  const setCollapsed = persisted ? store.setCollapsed : setLocalCollapsed;
  const setUnfolded = persisted ? store.setUnfolded : setLocalUnfolded;
  const markCleared = (ids: readonly string[]) => {
    if (persisted) store.clearSettled(ids);
    else { setLocalCleared(prev => new Set([...prev, ...ids])); setLocalUnfolded(false); }
  };
  const [expandedKey, setExpandedKey] = useState<string>();
  const [armedKey, setArmedKey] = useState<string>();

  const timings = new Map(records?.filter(record => record.kind === 'background').map(record => [record.native_id, record.timing]));
  // Older tasks can fall outside the loaded trace window. Read their timestamps
  // by supervision handle without paging the conversation or reading output.
  const missing = jobs.filter(job => (paged || !cleared.has(job.job_id)) && !jobActive(job) && !timings.get(job.job_id)?.ended_at).map(job => job.handle);
  const supervised = useReadSnapshot<Map<string, TraceTiming>>((signal, publish) => {
    if (!client || !sessionId) return;
    const proof = client.getSnapshot().views[sessionId]?.attachmentObservation;
    const current = () => !signal.aborted && client.isAttachmentObservationCurrent(sessionId, proof);
    const pending = new Set(missing);
    const found = new Map<string, TraceTiming>();
    async function read(client: AppServerClient, id: string) {
      let offset = 0;
      while (current() && pending.size) {
        const page = await client.request({ method: 'job/supervised', params: { target: client.target(id), offset } }, 'supervised_jobs', undefined, current, signal);
        if (!current()) return;
        for (const job of page.jobs) {
          if (pending.delete(job.id) && job.finished_at && job.started_at) {
            found.set(job.id, { started_at: job.started_at, ended_at: job.finished_at });
          }
        }
        if (!page.next_offset || page.next_offset <= offset) break;
        offset = page.next_offset;
      }
      if (current()) publish(found);
    }
    void read(client, sessionId).catch(() => {}); // Duration remains available if supervision is offline.
  }, [client, sessionId, storeKey], following && !collapsed && !!missing.length, JSON.stringify(missing));
  const timing = (job: RuntimeClientJob) => {
    const trace = timings.get(job.job_id);
    return trace?.ended_at || jobActive(job) ? trace : supervised?.get(job.handle) ?? trace;
  };
  const ordered = [...jobs].sort((left, right) => {
    if (jobActive(left) !== jobActive(right)) return jobActive(left) ? -1 : 1;
    const a = timing(left), b = timing(right);
    if (!a || !b) return 0;
    if (jobActive(left)) return Date.parse(b.started_at) - Date.parse(a.started_at);
    const finished = Date.parse(b.ended_at ?? b.started_at) - Date.parse(a.ended_at ?? a.started_at);
    return finished !== 0 ? finished : Date.parse(a.started_at) - Date.parse(b.started_at);
  });

  const live = ordered.filter(jobActive);
  const ended = ordered.filter(job => !jobActive(job) && !cleared.has(job.job_id));
  const visible = paged ? jobs : [...live, ...ended];
  const count = paged ? total ?? jobs.length : Math.max(visible.length, (total ?? 0) - cleared.size);
  const limit = Math.min(live.length, FOLD_LIMIT);
  const foldable = !paged && visible.length > FOLD_THRESHOLD;
  const shown = foldable && !unfolded ? visible.slice(0, limit) : visible;
  const tickMs = !following || collapsed || !shown.some(job => timing(job)) ? 0
    : shown.some(job => jobActive(job) && timing(job)) ? 1000 : 30_000;

  const now = useJobClock(tickMs);

  useEffect(() => {
    if (!armedKey) return;
    const timer = setTimeout(() => setArmedKey(undefined), KILL_ARM_MS);
    return () => clearTimeout(timer);
  }, [armedKey]);

  useEffect(() => {
    if (!jobs.some(job => job.job_id === armedKey && (job.state === 'running' || job.state === 'starting'))) {
      setArmedKey(undefined);
    }
  }, [jobs, armedKey]);

  useEffect(() => {
    if (expandedKey && !ordered.some(job => job.job_id === expandedKey)) setExpandedKey(undefined);
  }, [ordered, expandedKey]);

  if (!actions && !visible.length) return null;

  const item = (job: RuntimeClientJob) => (
    <BackgroundJobItem
      key={job.job_id}
      job={job}
      timing={timing(job)}
      now={now}
      stale={!following && jobActive(job)}
      expanded={expandedKey === job.job_id}
      onToggle={() => setExpandedKey(current => current === job.job_id ? undefined : job.job_id)}
      armed={armedKey === job.job_id}
      onArm={() => setArmedKey(current => current === job.job_id ? undefined : job.job_id)}
      stopping={!!pendingStops.get(job.job_id)?.()}
      onStopped={current => setPendingStops(previous => {
        const stops = new Map(previous);
        for (const [id, owned] of stops) if (!owned()) stops.delete(id);
        for (const row of jobs) if (!jobActive(row)) stops.delete(row.job_id);
        if (current()) stops.set(job.job_id, current);
        else stops.delete(job.job_id);
        return stops;
      })}
      client={client}
      sessionId={sessionId}
    />
  );

  const title = tx('common:activity.background-jobs');
  const clear = tx('common:activity.clear-ended-jobs');
  return <div className="group/jobs min-w-0">
    <div className="flex items-center min-h-6 gap-1 text-muted-foreground">
      <h2 aria-label={title} className="min-w-0 m-0 [font:var(--type-xxs-12)]">
        <button type="button" className="flex items-center gap-1.5 cursor-pointer hover:text-foreground" aria-label={title} aria-description={String(count)}
          aria-expanded={!collapsed} onClick={() => setCollapsed(!collapsed)}>
          {title}
          <span data-activity-badge="total" className="rounded-full min-w-4 h-4 px-1 bg-muted text-[11px] text-center tabular-nums leading-4">{count}</span>
          <IconChevronDownOutline14 size={14} className={collapsed ? '-rotate-90' : backgroundJobsCss.onInteraction}/>
        </button>
      </h2>
      <div className={`ml-auto flex ${visible.length ? backgroundJobsCss.onInteraction : ''}`}>
        {actions}
        {!paged && ended.length > 0 && <button type="button" className={backgroundJobsCss.action}
          title={clear} aria-label={clear} onClick={() => {
            markCleared(ended.map(job => job.job_id));
            if (ended.some(job => job.job_id === expandedKey)) setExpandedKey(undefined);
            if (!live.length && sessionId) document.getElementById(toggleElementId(sessionId))?.focus({ preventScroll: true });
          }}><Eraser size={14}/></button>}
      </div>
    </div>
    {!collapsed && <>
      {children}
      <HoverCardGroup>
        {shown.length > 0 && <ul className={backgroundJobsCss.list} data-jobs-section="" aria-label={title}>
          {shown.map(item)}
        </ul>}
      </HoverCardGroup>
      {foldable && <button type="button" className={backgroundJobsCss.fold} data-fold="" aria-expanded={unfolded}
        onClick={() => setUnfolded(!unfolded)}>
        {unfolded ? <IconChevronUpOutline14 size={14}/> : <IconChevronDownOutline14 size={14}/>}
        {unfolded ? tx('common:activity.jobs-fold-less') : tx('common:activity.jobs-more', { count: visible.length - limit })}
      </button>}
    </>}
  </div>;
}
