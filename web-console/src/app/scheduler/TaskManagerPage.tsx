/* Copyright (c) 2026 DeepSeek. MIT. Adapted from ui-schedule/TaskManagerPage; see PROVENANCE.md. */
import { useEffect, useRef, useState } from 'react';
import { useVirtualizer } from '@tanstack/react-virtual';
import clsx from 'clsx';
import { ClockIcon, PlusIcon, RefreshCwIcon, SearchIcon, XIcon } from 'lucide-react';
import type { AppServerClient } from '../../client/app-server';
import type { ProductHostWorkspaces } from '../../../shared/workspaces/host';
import type { WorkspaceAuthority } from '../../workspaces/authority';
import { useLocale } from '../../locale/react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Drawer, DrawerPopup } from '@/components/ui/drawer';
import { InputGroup, InputGroupAddon, InputGroupInput } from '@/components/ui/input-group';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import { useTaskCatalog, taskKey, taskRef, type TaskRef } from './model';
import { TaskDetail } from './TaskDetail';
import { taskCreation } from './creation';
import { TaskCreateDialog } from './TaskCreateDialog';
import { useTaskCopy } from './copy';
import { frequency, displayInstant } from './timing';
import { taskManagerCss } from './taskManagerCss';
import { schedCss } from './schedCss';

type Filter = 'enabled' | 'disabled' | 'completed' | 'all';

function useNarrowViewport() {
  const [narrow, setNarrow] = useState(() =>
    typeof window !== 'undefined' && typeof window.matchMedia === 'function'
      ? window.matchMedia('(max-width: 760px)').matches
      : false,
  );
  useEffect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return;
    const media = window.matchMedia('(max-width: 760px)');
    const sync = () => setNarrow(media.matches);
    sync();
    media.addEventListener('change', sync);
    return () => media.removeEventListener('change', sync);
  }, []);
  return narrow;
}

export function TaskManagerPage({ client, host, authority, openSession }: { client: AppServerClient; host: ProductHostWorkspaces; authority: WorkspaceAuthority; openSession: (ref: TaskRef) => void }) {
  const { model, records, connected, loading, issue } = useTaskCatalog(client), t = useTaskCopy(), locale = useLocale().active;
  useEffect(() => model.watchAll(), [model]);
  const [filter, setFilter] = useState<Filter>('enabled'), [query, setQuery] = useState('');
  const [selected, setSelected] = useState<{ ref: TaskRef; title: string }>();
  const invokerRef = useRef<HTMLButtonElement | null>(null);
  const isNarrow = useNarrowViewport();
  const creation = taskCreation(client, host);
  const [creating, setCreating] = useState(false);
  const newTask = () => setCreating(true);
  // Focus restoration is the drawer's contract: finalFocus on the popup below
  // targets the row that opened it for every close path (close button, Escape,
  // backdrop, swipe), not only the synchronous click path.
  const closeDetail = () => setSelected(undefined);
  const [contentMatches, setContentMatches] = useState<{ query: string; keys: ReadonlySet<string> }>();
  const [searching, setSearching] = useState(false), [searchFailed, setSearchFailed] = useState(false);
  const [now, setNow] = useState(Date.now);
  useEffect(() => { const timer = window.setInterval(() => setNow(Date.now()), 30_000); return () => window.clearInterval(timer); }, []);
  useEffect(() => { document.title = t('title') + ' — rustX'; return () => { document.title = 'rustX'; }; }, [locale]);
  const search = query.trim().toLocaleLowerCase();
  const recordVersion = records.map(row => taskKey(taskRef(row)) + ':' + row.revision).join('|');
  useEffect(() => {
    let current = true;
    setSearchFailed(false);
    if (!search || loading || !connected) { setSearching(false); return; }
    setSearching(true);
    const timer = window.setTimeout(() => {
      void model.searchContent(search, () => current).then(keys => { if (current) setContentMatches({ query: search, keys }); })
        .catch(() => { if (current) setSearchFailed(true); }).finally(() => { if (current) setSearching(false); });
    }, 250);
    return () => { current = false; window.clearTimeout(timer); };
  }, [search, recordVersion, loading, connected, model]);
  const rows = records.filter(row => (filter === 'all' || row.state === filter)
    && (!search || contentMatches?.query === search && contentMatches.keys.has(taskKey(taskRef(row))) || [row.title, row.binding.session_id, row.target.type === 'workflow' ? row.target.workflow_id : ''].some(value => value.toLocaleLowerCase().includes(search))))
    .sort((a, b) => (a.next_due_utc ?? '9999').localeCompare(b.next_due_utc ?? '9999') || a.title.localeCompare(b.title));
  const scroll = useRef<HTMLDivElement>(null);
  const virtual = useVirtualizer({ count: rows.length, getItemKey: index => taskKey(taskRef(rows[index])), getScrollElement: () => scroll.current, estimateSize: () => 80, gap: 2, overscan: 5, initialRect: { width: 700, height: 800 } });
  const selectedKey = selected && taskKey(selected.ref);
  const status = (state: Filter) => t(state === 'enabled' ? 'status.active' : state === 'disabled' ? 'status.paused' : state === 'completed' ? 'status.completed' : 'statusFilter.all');
  const statusVariant = (state: 'enabled' | 'disabled' | 'completed') =>
    state === 'enabled' ? 'success' : state === 'disabled' ? 'secondary' : 'outline';

  return <section className={taskManagerCss.page} aria-label={t('title')} data-shell-route="schedules" data-coss-surface="">
    <div className={taskManagerCss.listPane}><div ref={scroll} className={taskManagerCss.pageScroll}><div className={taskManagerCss.pageContent}>
      <header className={taskManagerCss.pageHeading}>
        <h1 className={taskManagerCss.pageTitle}>{t('title')}</h1>
        <div className={taskManagerCss.creationActions}>
          <Button variant="outline" size="coss-sm" disabled={!connected || loading} onClick={() => void model.refresh()}>
            <RefreshCwIcon className="size-3.5" aria-hidden="true" />
            <span>{t('action.refresh')}</span>
          </Button>
          <Button variant="default" size="coss-sm" onClick={newTask}>
            <PlusIcon className="size-3.5" aria-hidden="true" />
            <span>{t('new.action')}</span>
          </Button>
        </div>
      </header>
      <div className={taskManagerCss.filters}>
        <SegmentedControl size="sm" role="group" aria-label={t('statusFilter.label')}>
          {(['enabled', 'disabled', 'completed', 'all'] as const).map(value => (
            <SegmentedControlItem key={value} type="button" aria-pressed={filter === value} onClick={() => setFilter(value)}>
              {status(value)}
            </SegmentedControlItem>
          ))}
        </SegmentedControl>
        <InputGroup className="w-[240px] max-[760px]:w-full">
          <InputGroupAddon align="inline-start">
            <SearchIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
          </InputGroupAddon>
          <InputGroupInput
            size="sm"
            type="search"
            aria-label={t('search.label')}
            placeholder={t('search.placeholder')}
            value={query}
            onChange={event => setQuery(event.target.value)}
          />
          {query && (
            <InputGroupAddon align="inline-end">
              <Button variant="ghost" size="icon-xs" aria-label={t('search.clear')} onClick={() => setQuery('')}>
                <XIcon className="size-3.5" aria-hidden="true" />
              </Button>
            </InputGroupAddon>
          )}
        </InputGroup>
      </div>
      {!connected && <p className={taskManagerCss.notice} role="status">{t('connection.disconnected')}</p>}
      {issue && <div className={taskManagerCss.notice} role="alert"><p className="m-0 flex-1">{t('list.partial')}</p><Button variant="outline" size="coss-sm" disabled={!connected || loading} onClick={() => void model.refresh()}>{t('list.retry')}</Button></div>}
      {loading && !records.length && <p role="status" className={schedCss.loading}>{t('list.loading')}</p>}
      {searching && !rows.length && <p role="status" className={schedCss.loading}>{t('search.content-loading')}</p>}
      {searchFailed && <p role="alert" className={schedCss.loading}>{t('search.content-error')}</p>}
      {!loading && !searching && rows.length === 0 && <div className={taskManagerCss.empty}>
        <span className={taskManagerCss.emptyGlyph}><ClockIcon className="size-5" aria-hidden="true" /></span>
        <h2 className={taskManagerCss.emptyTitle}>{t(search ? 'list.noMatches' : filter === 'disabled' ? 'list.paused-empty' : filter === 'completed' ? 'list.ended-empty' : 'list.empty')}</h2>
        {!search && <Button variant="outline" size="coss-sm" className={taskManagerCss.emptyAction} onClick={newTask}>{t('empty.action')}</Button>}
      </div>}
      <ul className={taskManagerCss.listRows} aria-label={t('list.label')} aria-busy={loading || searching} style={{ height: virtual.getTotalSize(), position: 'relative' }}>
        {virtual.getVirtualItems().map(item => { const row = rows[item.index], key = taskKey(taskRef(row)), next = row.state === 'enabled' && row.next_due_utc && displayInstant(row.next_due_utc, locale, now);
          return <li key={key} ref={virtual.measureElement} data-index={item.index} className="border-b border-border/70" style={{ position: 'absolute', top: 0, left: 0, width: '100%', transform: 'translateY(' + item.start + 'px)' }}>
            <button type="button" className={clsx(taskManagerCss.row, selectedKey === key && taskManagerCss.selectedRow, row.state !== 'enabled' && taskManagerCss.endedRow)} aria-expanded={selectedKey === key}
              onClick={event => { invokerRef.current = event.currentTarget; setSelected({ ref: taskRef(row), title: row.title }); }}>
              <span className={taskManagerCss.rowGlyph}><ClockIcon className="size-4" aria-hidden="true" /></span>
              <span className={taskManagerCss.rowContent}>
                <span className="flex items-center gap-2 min-w-0">
                  <span className={taskManagerCss.rowTitle}>{row.title}</span>
                  <Badge variant={statusVariant(row.state)} size="sm" className="shrink-0">{status(row.state)}</Badge>
                </span>
                <span className={taskManagerCss.rowSummary}>
                  <span className={taskManagerCss.metadata}>{frequency(row.spec, t, locale)}</span>
                  {row.target.type === 'workflow' && <span className={taskManagerCss.metadata}>{t('target.workflow')}</span>}
                  {next && <span className={taskManagerCss.metadata}>{t('detail.nextRun')} · {next.absolute} ({next.relative})</span>}
                </span>
              </span>
            </button>
          </li>;
        })}
      </ul>
    </div></div></div>
    <Drawer open={!!selected} modal={isNarrow} disablePointerDismissal={!isNarrow} swipeDirection="right" onOpenChange={open => { if (!open) closeDetail(); }}>
      <DrawerPopup showBackdrop={isNarrow} role={isNarrow ? 'dialog' : 'presentation'} variant={isNarrow ? 'default' : 'inset'} className="p-0" aria-label={isNarrow ? (selected?.title ?? t('detail.label')) : undefined}
        finalFocus={() => invokerRef.current ?? false}>
        {selected && <TaskDetail key={selectedKey} client={client} task={selected.ref} title={selected.title} close={closeDetail} openSession={openSession}/>}
      </DrawerPopup>
    </Drawer>
    <TaskCreateDialog client={client} host={host} authority={authority} creation={creation} open={creating} close={() => setCreating(false)} created={(ref, title) => { setCreating(false); setSelected({ ref, title }); void model.refresh(); }}/>
  </section>;
}
