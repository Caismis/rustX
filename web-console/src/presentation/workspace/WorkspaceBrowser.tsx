import { Checkbox } from '@/components/ui/checkbox';
import { MessageResults, type MessageResultsProps } from './MessageResults';
import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted WorkspaceBrowser composition; see PROVENANCE.md. */
import { useEffect, useId, useImperativeHandle, useLayoutEffect, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import clsx from 'clsx';
import { IconSearchOutline16, IconCloseFill14, IconProjectAddOutline16, IconEllipsisOutline16 } from '../primitives/icons';
import { Menu } from '../primitives/Menu';
import { Tooltip } from '../primitives/Tooltip';
import { ProjectRowItem, SessionNodeItem, SearchResultItem, DraftConversationRow } from './Rows';
import type { DraftConversation, GroupNode, SessionNode } from './types';
import { workspaceBrowserCss } from './workspaceBrowserCss';
import { Input as TextInput } from '@/presentation/primitives/Input';

export interface SearchFocus { reveal: (from: HTMLElement | null) => void }

const SESSION_BATCH_SIZE = 5;

/** Running Session ids, observed only where folding needs them so execution
 * transitions never re-render the browser itself. */
export interface RunningSessions { subscribe(listener: () => void): () => void; getSnapshot(): readonly string[] }
const emptyRunningSessions: readonly string[] = [];
const NO_RUNNING: RunningSessions = { subscribe: () => () => undefined, getSnapshot: () => emptyRunningSessions };

function WorkspaceSessionRows({ sessions, selected, running: runningStore, renderRow }: {
  sessions: readonly SessionNode[];
  selected?: string;
  running: RunningSessions;
  renderRow: (node: SessionNode) => ReactNode;
}) {
  const tx = useTranslation();
  const running = useSyncExternalStore(runningStore.subscribe, runningStore.getSnapshot);
  const baseline = sessions.reduce((count, node, index) => node.id === selected || node.running || running.includes(node.id) ? Math.max(count, index + 1) : count, SESSION_BATCH_SIZE);
  const [limit, setLimit] = useState(baseline);
  const visible = Math.max(baseline, limit);
  if (visible > limit) setLimit(visible);
  const remaining = Math.max(0, sessions.length - visible);
  const expanded = remaining === 0;
  return <>
    {sessions.slice(0, visible).map(renderRow)}
    {sessions.length > baseline && <button type="button" className={workspaceBrowserCss.sessionOverflowButton} aria-expanded={expanded}
      onClick={() => setLimit(expanded ? baseline : remaining <= SESSION_BATCH_SIZE ? Infinity : visible + SESSION_BATCH_SIZE)}>
      {expanded ? tx('workspace:workspace-browser.show-less-sessions') : tx('workspace:workspace-browser.show-more-sessions', { count: remaining })}
    </button>}
  </>;
}

/** Native adapters supply facts/gestures. This component owns only visual state. */
export function WorkspaceBrowser({ messages, sessionStatus, searchFocus, dismissSidebar, unclassified = [], groups, sessions, selected, draft, query, search, open, rename, fork, remove, pin, copyId, closeView, closeAllViews,
  selectWorkspace, create, renameWorkspace, removeWorkspace, workspaceSettings, manageWorkspace, addWorkspace, addingWorkspace, refresh, previous, next, notices, renderSession = (_node, render) => render(_node), runningSessions = NO_RUNNING }: {
  messages?: MessageResultsProps;
  sessionStatus?: MessageResultsProps['status'];
  searchFocus?: React.Ref<SearchFocus>;
  dismissSidebar?: () => void;
  draft?: DraftConversation;
  runningSessions?: RunningSessions;
  unclassified?: readonly string[];
  renderSession?: (node: SessionNode, render: (node: SessionNode) => ReactNode) => ReactNode;
  workspaceSettings?: (id: string, label: string) => void;
  groups: readonly GroupNode[]; sessions: readonly SessionNode[]; selected?: string;
  query: string; search: (text: string) => void; open: (id: string) => void; rename: (id: string, returnFocus?: HTMLElement | null) => void;
  closeView?: (id: string) => void;
  pin?: (id: string) => void; copyId?: (id: string) => void;
  closeAllViews?: () => void;
  fork: (id: string) => void; remove: (id: string) => void; selectWorkspace: (id: string) => void; create: (id: string) => void;
  renameWorkspace: (id: string, title: string) => void; removeWorkspace: (id: string, title: string) => void;
  manageWorkspace?: (page: "manage" | "add" | "details", id?: string) => void;
  addWorkspace?: () => void; addingWorkspace?: boolean; refresh: () => void; previous?: () => void; next?: () => void; notices?: ReactNode;
}) {
  const tx = useTranslation();
  const [searchExpanded, setSearchExpanded] = useState(false), [flat, setFlat] = useState(false), [menu, setMenu] = useState(false);
  const [collapsed, setCollapsed] = useState<string[]>([]);
  const draftGroup = groups.find(group => group.workspaceId === draft?.workspaceId)?.key;
  useEffect(() => {
    if (draftGroup) setCollapsed(value => value.filter(key => key !== draftGroup));
  }, [draftGroup, draft?.binding]);
  const draftRow = draft && <DraftConversationRow focus={draft.focus}/>;
  const searchInput = useRef<HTMLInputElement>(null);
  const tree = useRef<HTMLDivElement>(null);
  const previousFocus = useRef<HTMLElement | null>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const [selection, select] = useState<string>();
  const searching = !!query.trim();
  const matches = searching && sessionStatus && sessionStatus !== 'ready' ? [] : sessions;
  const keys = searching ? [...matches.map(node => 'session:' + node.id), ...(messages?.hits.map(hit => hit.key) ?? [])] : [];
  const active = selection && keys.includes(selection) ? selection : undefined;
  const treeId = useId();
  const activeId = active ? treeId + '-selected' : undefined;
  useLayoutEffect(() => {
    if (active && tree.current && document.activeElement === searchInput.current) {
      tree.current.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest', behavior: 'instant' });
    }
  }, [active, matches.length]);
  const reveal = (from: HTMLElement | null) => {
    if (!searchExpanded || !previousFocus.current?.isConnected || !trigger.current?.closest('#home-sidebar')?.contains(from)) previousFocus.current = from;
    setSearchExpanded(true);
    searchInput.current?.focus();
    searchInput.current?.select();
  };
  useImperativeHandle(searchFocus, () => ({ reveal }));
  const change = (text: string) => {
    select(undefined);
    if (tree.current) tree.current.scrollTop = 0;
    search(text);
  };
  const dismiss = () => {
    const from = previousFocus.current;
    previousFocus.current = null;
    change('');
    setSearchExpanded(false);
    if (from && !trigger.current?.closest('#home-sidebar')?.contains(from)) dismissSidebar?.();
    requestAnimationFrame(() => {
      if (from?.isConnected) from.focus({ preventScroll: true });
      if (!from || document.activeElement !== from) trigger.current?.focus();
    });
  };
  const navigate = (event: React.KeyboardEvent) => {
    if (!searchExpanded || event.defaultPrevented) return;
    if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) { event.stopPropagation(); return; }
    if (event.key === 'Escape') {
      event.preventDefault();
      dismiss();
      return;
    }
    if (!keys.length || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    const input = event.target === searchInput.current;
    const rows = Array.from(tree.current?.querySelectorAll<HTMLElement>('[role="treeitem"]') ?? []);
    const index = input ? active ? keys.indexOf(active) : -1 : rows.indexOf(event.target as HTMLElement);
    if (input && event.key === 'Enter') {
      event.preventDefault();
      rows[Math.max(index, 0)]?.click();
    } else if ((input || index >= 0) && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
      event.preventDefault();
      const next = event.key === 'ArrowDown' ? (index + 1) % keys.length : index <= 0 ? keys.length - 1 : index - 1;
      select(keys[next]);
      if (!input) rows[next]?.focus({ preventScroll: true });
      if (!input) rows[next]?.scrollIntoView?.({ block: 'nearest', behavior: 'instant' });
    }
  };
  const row = (node: SessionNode) => renderSession(node, node => <SessionNodeItem key={node.id} node={node} currentId={selected} now={Date.now()} onOpen={open} onRename={rename} onFork={fork} onDelete={remove} onPin={pin} onCopyId={copyId} menuFocusOwner={tree} t={tx} />);
  return <section onKeyDown={navigate} className={workspaceBrowserCss.root} aria-label={tx('workspace:workspace-browser.workspaces-and-sessions')}>
    <div className={workspaceBrowserCss.sectionHeader}>
      {<span className={clsx(workspaceBrowserCss.sectionLabel, workspaceBrowserCss.wide, searchExpanded && workspaceBrowserCss.sectionLabelHidden)}>{flat ? tx('workspace:workspace-browser.sessions') : tx('workspace:workspace-browser.workspaces')}</span>}
      {<div className={clsx(workspaceBrowserCss.searchSlot, searchExpanded && workspaceBrowserCss.searchSlotExpanded)}><div className={clsx(workspaceBrowserCss.search, searchExpanded && workspaceBrowserCss.searchExpanded)}>
        <button ref={trigger} type="button" className={workspaceBrowserCss.searchButton} aria-label={tx('workspace:workspace-browser.search-sessions')} aria-expanded={searchExpanded} onClick={() => reveal(trigger.current)}><IconSearchOutline16 size={searchExpanded ? 11 : 14} /></button>
        <TextInput unstyled ref={searchInput} aria-controls={treeId} aria-activedescendant={activeId} className={workspaceBrowserCss.searchInput} aria-label={tx('workspace:workspace-browser.search-session-metadata')} placeholder={tx('workspace:workspace-browser.search-sessions-2')} maxLength={256} value={query} tabIndex={searchExpanded ? 0 : -1} onChange={e => change(e.target.value)} />
        {searchExpanded && <button type="button" className={workspaceBrowserCss.clearButton} aria-label={tx('workspace:workspace-browser.clear-search')} onClick={e => { e.stopPropagation(); dismiss(); }}><IconCloseFill14 /></button>}
      </div></div>}
      <div className={clsx(workspaceBrowserCss.headerActions, searchExpanded && workspaceBrowserCss.headerActionsHidden)}>
        {<Menu open={menu} onClose={() => setMenu(false)} autoFocus listClassName={workspaceBrowserCss.viewOptionsMenu} anchor={<button type="button" className={workspaceBrowserCss.iconButton} aria-label={tx('workspace:workspace-browser.view-options')} onClick={() => setMenu(!menu)}><IconEllipsisOutline16 /></button>}
          items={[...(manageWorkspace ? [{id:'manage', label:tx('workspace:managed.manage')}] : []), { id: 'group', label: flat ? tx('workspace:workspace-browser.grouped-view') : tx('workspace:workspace-browser.flat-view') }, { id: 'refresh', label: tx('workspace:workspace-browser.refresh-list') },
            ...(closeView && sessions.some(node => node.viewOpen) ? [{ id: 'close-view', label: tx('workspace:workspace-browser.close-view'), submenu: sessions.filter(node => node.viewOpen).map(node => ({ id: `close:${node.id}`, label: node.title })) }] : []),
            ...(closeAllViews ? [{ id: 'close-views', label: tx('workspace:workspace-browser.close-all-views') }] : [])]}
          onSelect={id => { setMenu(false); if (id === 'manage') manageWorkspace?.('manage'); else if (id === 'group') setFlat(!flat); else if (id === 'close-views') closeAllViews?.(); else if (id.startsWith('close:')) closeView?.(id.slice(6)); else refresh(); }} />}
        {addWorkspace && <Tooltip label={tx('workspace:workspace-navigation.add-workspace')}><button type="button" className={workspaceBrowserCss.iconButton} aria-label={tx('workspace:workspace-navigation.add-workspace')} disabled={addingWorkspace} aria-busy={addingWorkspace || undefined} onClick={addWorkspace}><IconProjectAddOutline16 size={16} /></button></Tooltip>}
      </div>
    </div>

    {searching && messages && <label className="flex min-h-8 items-center gap-2 px-2 text-sm">
      <Checkbox checked={messages.tools} onCheckedChange={messages.toggle}/>{tx('workspace:search.tools')}
    </label>}
    <div className={workspaceBrowserCss.listArea}>{<div className={clsx(workspaceBrowserCss.treeBody, workspaceBrowserCss.wide)}><div ref={tree} id={treeId} className={workspaceBrowserCss.list} role="tree" aria-label={tx('workspace:workspace-browser.session-browser')} tabIndex={-1}>
      {notices}
      {searching ? <>
        <h3 className={workspaceBrowserCss.searchStatus}>{tx('workspace:workspace-browser.sessions')}</h3>
        {sessionStatus === 'loading' || sessionStatus === 'failed' || !matches.length ?
          <p className={workspaceBrowserCss.searchStatus} role="status">{tx(sessionStatus === 'loading' ? 'workspace:search.loading' : sessionStatus === 'failed' ? 'workspace:search.sessionsFailed' : 'workspace:workspace-browser.no-matching-sessions')}</p> :
          matches.map(node => renderSession(node, node => <SearchResultItem key={node.id}
            result={{ ...node, workspace: groups.find(group => group.sessions.some(session => session.id === node.id))?.label ?? '' }}
            selectedId={active === 'session:' + node.id ? activeId : undefined} onOpen={id => { select('session:' + id); open(id); }} t={tx} />))}
        {messages && <MessageResults activeId={activeId} messages={messages} selected={active} select={select}/>}
      </> : flat || groups.length === 0 ? <>{draftRow}{sessions.map(row)}</> : groups.map(group => <div className={workspaceBrowserCss.groupSection} key={group.key} data-workspace-group={group.key}>
        <ProjectRowItem group={{ ...group, label: group.removing ? group.label + ' · ' + tx('workspace:workspace-navigation.removal-pending') : group.label,
          expanded: !collapsed.includes(group.key) }} menuFocusOwner={tree} t={tx}
          onToggle={() => setCollapsed(value => value.includes(group.key) ? value.filter(id => id !== group.key) : [...value, group.key])}
          onSelect={() => !group.removing && group.workspaceId && selectWorkspace(group.workspaceId)} onCreate={() => !group.removing && group.workspaceId && create(group.workspaceId)}
          actions={group.workspaceId ? { details: manageWorkspace ? () => manageWorkspace('details', group.workspaceId) : undefined, copy: manageWorkspace && group.templateEligible && !group.removing ? () => manageWorkspace('add', group.workspaceId) : undefined, settings: !group.removing && workspaceSettings ? () => workspaceSettings(group.workspaceId!, group.label) : undefined, rename: () => renameWorkspace(group.workspaceId!, group.label), delete: () => removeWorkspace(group.workspaceId!, group.label) } : undefined} />
        {!collapsed.includes(group.key) && <>{group.key === draftGroup && draftRow}<WorkspaceSessionRows sessions={group.sessions} selected={selected} running={runningSessions} renderRow={row} /></>}
      </div>)}
      {!flat && !searching && groups.length > 0 && sessions.some(session => !unclassified.includes(session.id) && !groups.some(group => group.sessions.some(member => member.id === session.id))) && <details><summary>{tx('workspace:workspace-browser.sessions-outside-registered-workspaces')}</summary>{sessions.filter(session => !unclassified.includes(session.id) && !groups.some(group => group.sessions.some(member => member.id === session.id))).map(row)}</details>}
      {!flat && !searching && groups.length > 0 && unclassified.length > 0 && <section aria-label={tx('workspace:association.unclassified')}><p>{tx('workspace:association.unclassified')}</p>{sessions.filter(session => unclassified.includes(session.id)).map(row)}</section>}
      {!searching && !sessions.length && !draft && <p className={workspaceBrowserCss.empty}>{tx('workspace:workspace-browser.no-sessions-yet')}</p>}
    </div><div className={workspaceBrowserCss.fade} /></div>}</div>
    {(previous || next) && <div><button type="button" className={workspaceBrowserCss.sessionOverflowButton} disabled={!previous} onClick={previous}>{tx('workspace:workspace-browser.previous')}</button><button type="button" className={workspaceBrowserCss.sessionOverflowButton} disabled={!next} onClick={next}>{tx('workspace:workspace-browser.next')}</button></div>}
  </section>;
}
