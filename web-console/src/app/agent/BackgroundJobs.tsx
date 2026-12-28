/* Copyright (c) 2026 DeepSeek. MIT. Adapted from ui-jobs JobsSection.tsx; see PROVENANCE.md. */
import { readFreshCut } from '../../client/trace-content';
import { retainJobProgress } from '../../client/job-observation';
import { useCallback, useEffect, useState, useSyncExternalStore } from 'react';
import type { RuntimeClientJob, RuntimeClientJobPage, TraceRecord } from '../../../../protocol/app-server/v106';
import type { AppServerClient } from '../../client/app-server';
import { useClientSelector } from '../../client/selectors';
import { useTranslation } from '../../locale/react';
import { IconChevronDownOutline14, IconChevronUpOutline14 } from '../../presentation/primitives/icons';
import { HoverCardGroup } from '../../presentation/primitives/HoverCard';
import { BackgroundJobItem } from './BackgroundJobItem';
import { useJobsSessionStore, type JobGroup, type PendingStops } from './jobs-store';
import { jobActive } from './job-state';
import { toggleElementId } from './session-panel-state';
import { backgroundJobsCss } from './backgroundJobsCss';

const NO_JOBS: RuntimeClientJob[] = [];
const FOLD_LIMIT = 5;
const KILL_ARM_MS = 3000;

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
  return <>
    {listing && page && <p role="status" className={backgroundJobsCss.notice}>
      {tx(listing.activeOnly ? 'common:activity.jobs-active-page' : 'common:activity.jobs-page', { count: page.returned, total: page.matched })}
    </p>}
    {error && <p role="alert" className={backgroundJobsCss.noticeError}>{error}</p>}
    <div className={`${backgroundJobsCss.sectionHeader} flex-wrap gap-2`} aria-busy={pending}>
      <button type="button" className={backgroundJobsCss.sectionClear} disabled={disabled} onClick={() => void load(false)}>{tx('common:activity.jobs-all')}</button>
      <button type="button" className={backgroundJobsCss.sectionClear} disabled={disabled} onClick={() => void load(true)}>{tx('common:activity.jobs-browse-active')}</button>
      {listing && page?.next_cursor && <button type="button" className={backgroundJobsCss.sectionClear} disabled={disabled}
        onClick={() => void load(listing.activeOnly, page.next_cursor!)}>{tx('common:activity.jobs-next')}</button>}
      {listing && <button type="button" className={backgroundJobsCss.sectionClear} disabled={pending}
        onClick={() => { setListing(undefined); setError(undefined); }}>{tx('common:activity.jobs-preview')}</button>}
    </div>
    {!following && jobs.some(jobActive) && <p role="status" className={backgroundJobsCss.notice}>{tx('common:session-product.observation-unavailable')}</p>}
    <BackgroundJobsSection following={following} jobs={jobs} paged={!!page} records={records} client={client} sessionId={sessionId} storeKey={storeKey}/>
  </>;
}

/** Ordered running + finished background jobs list with 5-row folds and session-persisted clear. */
export function BackgroundJobsSection({ jobs, following = true, paged = false, records, client, sessionId, storeKey }: {
  jobs: readonly RuntimeClientJob[];
  following?: boolean;
  paged?: boolean;
  records?: readonly TraceRecord[];
  client?: AppServerClient;
  sessionId?: string;
  storeKey?: string;
}) {
  const tx = useTranslation();
  const [localEndedOpen, setLocalEndedOpen] = useState<boolean>();
  const [localUnfolded, setLocalUnfolded] = useState<Record<JobGroup, boolean>>({ live: false, settled: false });
  const [localCleared, setLocalCleared] = useState<ReadonlySet<string>>(new Set());
  const [localStops, setLocalStops] = useState<PendingStops>(new Map());
  const store = useJobsSessionStore(client, storeKey);
  const persisted = !!(client && storeKey);
  const endedOpen = persisted ? store.state.settledOpen : localEndedOpen;
  const unfolded = persisted ? store.state.unfolded : localUnfolded;
  const cleared = persisted ? store.state.cleared : localCleared;
  const pendingStops = persisted ? store.state.pendingStops : localStops;
  const setPendingStops = persisted ? store.setPendingStops : setLocalStops;

  const setEndedOpen = (value: boolean) => { if (persisted) store.setSettledOpen(value); else setLocalEndedOpen(value); };
  const setUnfolded = (group: JobGroup, value: boolean) => { if (persisted) store.setUnfolded(group, value); else setLocalUnfolded(prev => ({ ...prev, [group]: value })); };
  const markCleared = (ids: readonly string[]) => {
    if (persisted) store.clearSettled(ids);
    else { setLocalCleared(prev => new Set([...prev, ...ids])); setLocalUnfolded(prev => ({ ...prev, settled: false })); }
  };
  const [expandedKey, setExpandedKey] = useState<string>();
  const [armedKey, setArmedKey] = useState<string>();
  const [now, setNow] = useState(() => following ? Date.now() : undefined);

  const timings = new Map(records?.filter(record => record.kind === 'background').map(record => [record.native_id, record.timing]));
  const timing = (job: RuntimeClientJob) => timings.get(job.job_id);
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
  const endedExpanded = endedOpen ?? (live.length === 0 || ended.some(job => job.job_id === expandedKey));
  const liveFoldable = live.length > FOLD_LIMIT + 1;
  const shownLive = liveFoldable && !unfolded.live ? live.slice(0, FOLD_LIMIT) : live;
  const endedFoldable = ended.length > FOLD_LIMIT + 1;
  const openEnded = endedExpanded ? ended : NO_JOBS;
  const shownEnded = endedFoldable && !unfolded.settled ? openEnded.slice(0, FOLD_LIMIT) : openEnded;
  const visible = live.length + ended.length > 0;
  const ticking = following && live.some(job => timings.has(job.job_id));

  useEffect(() => {
    if (!ticking) return;
    setNow(Date.now());
    const clock = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(clock);
  }, [ticking]);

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

  if (paged ? !jobs.length : !visible) return null;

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

  if (paged) return <HoverCardGroup>
    <ul className={backgroundJobsCss.list} data-jobs-section="" aria-label={tx('common:activity.background-jobs')}>
      {jobs.map(item)}
    </ul>
  </HoverCardGroup>;

  const fold = (group: JobGroup, hidden: number) => {
    const expanded = unfolded[group];
    const label = expanded
      ? tx('common:activity.jobs-fold-less')
      : tx(group === 'live' ? 'common:activity.jobs-live-more' : 'common:activity.jobs-ended-more', { count: hidden });
    const name = tx(group === 'live' ? 'common:activity.jobs-live-fold-name' : 'common:activity.jobs-ended-fold-name', { label });
    return (
      <li key={`fold-${group}`} className={backgroundJobsCss.item}>
        <div data-session-panel-row="fold">
          <button
            type="button"
            data-fold=""
            data-row-part="body"
            aria-expanded={expanded}
            aria-label={name}
            onClick={() => setUnfolded(group, !expanded)}
          >
            <span data-row-part="icon" aria-hidden="true">
              {expanded ? <IconChevronUpOutline14 size={14}/> : <IconChevronDownOutline14 size={14}/>}
            </span>
            <span data-row-part="content">{label}</span>
          </button>
        </div>
      </li>
    );
  };

  return (
    <HoverCardGroup>
      <ul className={backgroundJobsCss.list} data-jobs-section="" aria-label={tx('common:activity.background-jobs')}>
        {/* One keyed list keeps the expanded output mounted when a Job settles. */}
        {[
          ...shownLive.map(item),
          liveFoldable && fold('live', live.length - FOLD_LIMIT),
          ended.length > 0 && <li key="finished-header" className={backgroundJobsCss.sectionHeader}>
            <button
              type="button"
              className={backgroundJobsCss.sectionToggle}
              aria-expanded={endedExpanded}
              onClick={() => setEndedOpen(!endedExpanded)}
            >
              {tx('common:activity.jobs-ended', { count: ended.length })}
              <IconChevronDownOutline14
                size={14}
                className={endedExpanded ? `${backgroundJobsCss.sectionChevron} ${backgroundJobsCss.sectionChevronOpen}` : backgroundJobsCss.sectionChevron}
              />
            </button>
            <button
              type="button"
              className={backgroundJobsCss.sectionClear}
              aria-label={tx('common:activity.clear-ended-jobs')}
              onClick={() => {
                markCleared(ended.map(job => job.job_id));
                if (ended.some(job => job.job_id === expandedKey)) setExpandedKey(undefined);
                if (!live.length && sessionId) {
                  document.getElementById(toggleElementId(sessionId))?.focus({ preventScroll: true });
                }
              }}
            >
              {tx('common:activity.clear-jobs')}
            </button>
          </li>,
          ...shownEnded.map(item),
          endedExpanded && endedFoldable && fold('settled', ended.length - FOLD_LIMIT),
        ]}
      </ul>
    </HoverCardGroup>
  );
}
