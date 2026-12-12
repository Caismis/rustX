/* Copyright (c) 2026 DeepSeek. MIT. Adapted from FilesBody and TextPreview; see PROVENANCE.md. */
import { PreviewFrame } from '../../presentation/right-panel/PreviewFrame';
import { TextLines } from '../../presentation/right-panel/TextLines';
import { LoadingIndicator } from '../../presentation/primitives/LoadingIndicator';
import type { ReactNode } from 'react';
import { ViewerMenu } from './workbench-documents/ViewerMenu';
import { DocumentBody } from './workbench-documents/DocumentBody';
import { preloadGeometry } from './documents/GeometryDocument';
import { GeometryLoading } from './documents/GeometryLoading';
import { documentFailure } from './documents/errors';
import { viewersForPath, loadsBytes, type Viewer } from './workbench-documents/definitions';
import type { PreviewViewState } from '../../presentation/right-panel/preview-view-state';
import { useCallback, useEffect, useLayoutEffect, useReducer, useRef, useState, useSyncExternalStore } from 'react';
import { PreviewContentCache, PreviewContentOwner } from '../../client/preview-content';
import { readGeometrySource } from '../../client/geometry-source';
import type { PreviewObservation } from '../../../shared/file-observation.ts';
import { FILE_PREVIEW_LIMITS, isFileData, type FilePreviewOperation } from '../../../shared/file-preview';
import { Button } from '../../presentation/primitives/Button';
import { useViewScroll } from '../../presentation/right-panel/use-view-scroll';
import type { WorkbenchRequest, WorkbenchResult } from '../../../shared/workspaces/workbench';
import { useTranslation } from '../../locale/react';
import { FileTypeIcon } from '../../presentation/primitives/FileTypeIcon';
import { PathLabel } from '../../presentation/primitives/PathLabel';
import { languageForPath } from '../../presentation/primitives/file-language';
import { CodeBlock } from '../../presentation/markdown/CodeBlock';
import { Menu } from '../../presentation/primitives/Menu';
import { IconFolderClose16, IconFolderOpenOutline16, IconRefreshOutline16, IconWrapLinesOutline16, IconCodeOutline16, IconChevronDownOutline14, IconSearchOutline16, IconCloseOutline16 } from '../../presentation/primitives/icons';
import { workbenchFilesCss } from '../../presentation/right-panel/workbenchFilesCss';
import type { DesktopApplication } from '../../../shared/workspaces/desktop';
export type WorkbenchCall = ((request: WorkbenchRequest, signal?: AbortSignal) => Promise<WorkbenchResult>) & { nativeStepPreview?: boolean; openPreview?: (path: string, signal: AbortSignal) => Promise<FilePreviewOperation>; observe?: (path: string, changed: () => void, signal: AbortSignal) => Promise<PreviewObservation> };
/** Logical tab state; only inert layout/view metadata is persisted. */
export interface FileTabView { line?: number; focusRevision?: number; treeFocus?: string; expanded: Set<string>; levels: Map<string, WorkbenchResult & { continued?: boolean }>; cwd: string; revision: number; mode?: Viewer; document?: PreviewViewState; top: number; left: number; wrap: boolean; cache: PreviewContentCache; current(): boolean; preview?: { call: WorkbenchCall; path: string; owner: PreviewContentOwner; dispose(): void } }
export const fileTabView = (cache = new PreviewContentCache(), current = () => true): FileTabView => ({ expanded: new Set(), levels: new Map(), cwd: '', revision: 0, top: 0, left: 0, wrap: true, cache, current });
const byName = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });
function Reload({ reload }: { reload: () => void }) {
  const tx = useTranslation(); const label = tx('artifacts:workbench.refresh');
  return <button type="button" className={workbenchFilesCss.tool} aria-label={label} title={label} onClick={reload}><IconRefreshOutline16/></button>;
}
const IGNORED_SEARCH_DIRS = new Set(['.git', 'node_modules', 'target', 'dist', '.next', '.turbo', '.cache']);
const MAX_SEARCH_MATCHES = 200;
const MAX_SEARCH_PAGES = 250;

/** Search owns independent cursors. Keep only the current page on each ancestor,
 * so searching never consumes a tree continuation or fills the tree cache. */
async function* searchFiles(call: WorkbenchCall, query: string, signal: AbortSignal): AsyncGenerator<string[], string[]> {
  type Level = { path: string; page?: WorkbenchResult; index: number };
  const stack: Level[] = [{ path: '', index: 0 }];
  let matches: string[] = [], pages = 0;
  while (stack.length) {
    signal.throwIfAborted();
    const level = stack.at(-1)!;
    const entry = level.page?.entries?.[level.index];
    if (!entry && level.page && !level.page.nextDirectoryPage) { stack.pop(); continue; }
    if (matches.length === MAX_SEARCH_MATCHES || (!entry && pages === MAX_SEARCH_PAGES)) {
      yield matches;
      matches = []; pages = 0;
      continue;
    }
    if (!entry) {
      const continuation = level.page?.nextDirectoryPage;
      level.page = await call({ kind: 'files', path: level.path, ...(continuation && { continuation }) }, signal);
      level.index = 0; pages++;
      continue;
    }
    level.index++;
    if (entry.link) continue;
    const child = [level.path, entry.name].filter(Boolean).join('/');
    if (entry.directory) {
      if (!IGNORED_SEARCH_DIRS.has(entry.name)) stack.push({ path: child, index: 0 });
    } else if (child.toLowerCase().includes(query)) matches.push(child);
  }
  return matches;
}

export function WorkspaceFiles({ call, view, onOpen, embedded = false, current }: { call: WorkbenchCall; view: FileTabView; onOpen: (path: string) => void; embedded?: boolean; current?: string }) {
  const tx = useTranslation(), [, redraw] = useReducer(n => n + 1, 0);
  const [revision, setRevision] = useState(view.revision), body = useRef<HTMLDivElement>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [searchState, setSearchState] = useState<{ results: string[]; loading: boolean; error: string; more?: () => void; found?: boolean }>({ results: [], loading: false, error: '' });
  const searchInput = useRef<HTMLInputElement>(null);
  useLayoutEffect(() => {
    const el = body.current!; el.scrollTop = view.top;
    if (view.treeFocus) [...el.querySelectorAll<HTMLButtonElement>('[data-files-focus]')].find(row => row.dataset.filesFocus === view.treeFocus)?.focus({ preventScroll: true });
    return () => {
      view.top = el.scrollTop;
      const active = document.activeElement;
      view.treeFocus = active instanceof HTMLElement && el.contains(active) ? active.dataset.filesFocus : undefined;
    };
  }, [view]);
  useEffect(() => {
    if (searchOpen) searchInput.current?.focus();
  }, [searchOpen]);
  const trimmedQuery = query.trim().toLowerCase();
  useEffect(() => {
    if (!searchOpen || !trimmedQuery) {
      setSearchState({ results: [], loading: false, error: '' });
      return;
    }
    const abort = new AbortController();
    const search = searchFiles(call, trimmedQuery, abort.signal);
    const active = () => !abort.signal.aborted && revision === view.revision && view.current();
    let found = false;
    const run = async () => {
      setSearchState({ results: [], loading: true, error: '' });
      try {
        const { value: results, done } = await search.next();
        if (!active()) return;
        found ||= results.length > 0;
        results.sort(byName.compare);
        setSearchState({ results, loading: false, error: '', more: done ? undefined : run, found });
      } catch (cause) {
        if (active()) setSearchState({ results: [], loading: false, error: String(cause) });
      }
    };
    void run();
    return () => abort.abort();
  }, [searchOpen, trimmedQuery, call, view, revision]);
  const loaded = useCallback((result: WorkbenchResult) => { view.cwd = result.cwd ?? ''; redraw(); }, [view]);
  return <section className={workbenchFilesCss.root} aria-label={tx('artifacts:workbench.files')} data-workbench-files>
    {!embedded && <div className={workbenchFilesCss.header}>
      <PathLabel path={view.cwd} className={workbenchFilesCss.path}/>
      <Reload reload={() => { view.revision++; view.levels.clear(); setRevision(view.revision); }}/>
      <button type="button" className={workbenchFilesCss.tool} aria-label={tx('artifacts:workbench.search-files')} title={tx('artifacts:workbench.search-files')} aria-expanded={searchOpen} aria-pressed={searchOpen} data-files-search-toggle=""
        onClick={() => { setSearchOpen(open => { if (open) setQuery(''); return !open; }); }}>
        <IconSearchOutline16/>
      </button>
      <OpenFileApp call={call} path="" directory/>
    </div>}
    {searchOpen && <div className={workbenchFilesCss.searchBar}>
      <div className={workbenchFilesCss.searchField}>
        <IconSearchOutline16 size={13} className={workbenchFilesCss.searchIcon}/>
        <input ref={searchInput} type="search" className={workbenchFilesCss.searchInput} data-files-search="" aria-label={tx('artifacts:workbench.search-files')} placeholder={tx('artifacts:workbench.search-placeholder')}
          value={query} onChange={event => setQuery(event.currentTarget.value)}
          onKeyDown={event => {
            if (event.key === 'Escape') {
              event.stopPropagation();
              if (query) setQuery('');
              else setSearchOpen(false);
            }
          }}/>
        {query && <button type="button" className={workbenchFilesCss.searchClear} aria-label={tx('artifacts:workbench.search-clear')} onClick={() => { setQuery(''); searchInput.current?.focus(); }}><IconCloseOutline16 size={12}/></button>}
      </div>
    </div>}
    <div className={workbenchFilesCss.body} ref={body} data-files-body>
      {searchOpen && trimmedQuery ? (
        <ul className={workbenchFilesCss.level}>
          {searchState.error && <li className={workbenchFilesCss.noteCls} role="alert">{searchState.error}</li>}
          {searchState.loading && !searchState.results.length && <li className={workbenchFilesCss.noteCls}>{tx('artifacts:workbench.loading')}</li>}
          {!searchState.loading && !searchState.error && !searchState.more && !searchState.found && !searchState.results.length && <li className={workbenchFilesCss.noteCls} data-files-row="search-empty">{tx('artifacts:workbench.search-empty')}</li>}
          {searchState.results.map(filePath => {
            const slash = filePath.lastIndexOf('/');
            const name = slash >= 0 ? filePath.slice(slash + 1) : filePath;
            const dir = slash >= 0 ? filePath.slice(0, slash) : '';
            return <li className={workbenchFilesCss.item} key={filePath} data-files-path={filePath}>
              <button type="button" className={workbenchFilesCss.row} aria-current={filePath === current ? 'page' : undefined} title={filePath} onClick={() => onOpen(filePath)}>
                <FileTypeIcon path={name} size={16} className={workbenchFilesCss.fileIcon}/>
                <span className={workbenchFilesCss.name}>{name}</span>
                {dir && <span className={workbenchFilesCss.searchDir}>{dir}</span>}
              </button>
            </li>;
          })}
          {searchState.more && <li><button type="button" className={workbenchFilesCss.row} onClick={searchState.more}>{tx('artifacts:workbench.search-continue')}</button></li>}
          {searchState.found && !searchState.results.length && !searchState.more && <li className={workbenchFilesCss.noteCls}>{tx('artifacts:workbench.search-end')}</li>}
        </ul>
      ) : <Directory key={revision} path="" {...{ call, view, revision, onOpen, loaded, current }}/>}
    </div>
  </section>;
}
function Directory({ path, call, view, revision, onOpen, loaded, current }: { path: string; call: WorkbenchCall; view: FileTabView; revision: number; onOpen: (path: string) => void; loaded: (result: WorkbenchResult) => void; current?: string }) {
  const tx = useTranslation(), [, redraw] = useReducer(n => n + 1, 0);
  const [error, setError] = useState('');
  const [request, setRequest] = useState<{ continuation?: string } | null>(() => view.levels.has(path) ? null : {});
  const list = useRef<HTMLUListElement>(null), focusPage = useRef(false);
  useLayoutEffect(() => {
    if (!request && focusPage.current) {
      focusPage.current = false;
      list.current?.querySelector<HTMLButtonElement>('button:not(:disabled)')?.focus();
    }
  }, [request]);
  useEffect(() => {
    if (!request) return;
    const abort = new AbortController();
    const active = () => !abort.signal.aborted && revision === view.revision && view.current();
    const finish = () => {
      focusPage.current = !!list.current?.contains(document.activeElement);
      if (view.levels.has(path)) {
        // Retire descendants when replacing the page that contained them.
        const descendant = (child: string) => child !== path && (!path || child.startsWith(path + '/'));
        for (const child of view.levels.keys()) if (descendant(child)) view.levels.delete(child);
        for (const child of view.expanded) if (descendant(child)) view.expanded.delete(child);
      }
      setRequest(null);
    };
    void call({ kind: 'files', path, ...request }, abort.signal).then(result => {
      if (!active()) return;
      finish();
      view.levels.set(path, { ...result, continued: !!request.continuation });
      setError('');
      if (!path) loaded(result);
    }, cause => {
      if (!active()) return;
      finish();
      view.levels.delete(path);
      setError(cause?.kind === 'source_changed' ? 'source_changed' : String(cause));
    });
    return () => abort.abort();
  }, [call, path, view, revision, loaded, request]);
  const value = view.levels.get(path);
  const navigate = (continuation?: string) => {
    if (request) return;
    setRequest(continuation ? { continuation } : {});
  };
  return <ul className={workbenchFilesCss.level} ref={list} aria-busy={!!request}>
    {error ? <li className={workbenchFilesCss.noteCls} role="alert">{error === 'source_changed' ? tx('artifacts:workbench.directory-changed') : error}</li> : !value ? <li className={workbenchFilesCss.noteCls}>{tx('artifacts:workbench.loading')}</li> : !value.entries?.length ? <li className={workbenchFilesCss.noteCls}>{tx('artifacts:workbench.empty')}</li> : [...value.entries].sort((a,b) => Number(b.directory) - Number(a.directory) || byName.compare(a.name,b.name)).map(entry => {
      const child = [path, entry.name].filter(Boolean).join('/'), expanded = view.expanded.has(child);
      return <li className={workbenchFilesCss.item} key={entry.name} data-files-path={child}>
        <button type="button" className={workbenchFilesCss.row} data-files-focus={child} aria-current={child === current ? 'page' : undefined} disabled={entry.link} title={entry.link ? tx('artifacts:workbench.symlink') : entry.name} aria-expanded={entry.directory ? expanded : undefined} onClick={() => {
          if (entry.directory) { if (expanded) view.expanded.delete(child); else view.expanded.add(child); redraw(); } else onOpen(child);
        }}>{entry.directory ? expanded ? <IconFolderOpenOutline16 className={workbenchFilesCss.icon}/> : <IconFolderClose16 className={workbenchFilesCss.icon}/> : <FileTypeIcon path={entry.name} size={16} className={workbenchFilesCss.fileIcon}/>}<span className={workbenchFilesCss.name}>{entry.name}</span></button>
        {entry.directory && expanded && <Directory path={child} {...{ call, view, revision, onOpen, loaded, current }}/ >}
      </li>;
    })}
    {value?.nextDirectoryPage && <li><button type="button" className={workbenchFilesCss.row} aria-disabled={!!request} data-files-focus={`/next/${path}`}
      onClick={() => navigate(value.nextDirectoryPage)}>{tx('artifacts:workbench.directory-next')}</button></li>}
    {(value?.continued || error) && <li><button type="button" className={workbenchFilesCss.row} aria-disabled={!!request} data-files-focus={`/first/${path}`}
      onClick={() => navigate()}>{tx('artifacts:workbench.directory-first')}</button></li>}
  </ul>;
}
export function WorkspaceFile({ path, call, view, onOpen, visible = true, navigator, tools }: { navigator?: ReactNode; tools?: ReactNode; visible?: boolean; path: string; call: WorkbenchCall; view: FileTabView; onOpen:(path:string)=>void }) {
  const tx = useTranslation();
  const nativeStep = call.nativeStepPreview === true && /\.(?:step|stp)$/i.test(path);
  const [wrap, setWrap] = useState(view.wrap);
  const [mode, setMode] = useState<Viewer>(view.mode ?? viewersForPath(path)[0]);
  if (!view.preview || view.preview.path !== path) {
    view.preview?.dispose();
    const lifetime = new AbortController();
    const read = async (request: WorkbenchRequest, signal: AbortSignal) => {
      const value = await view.preview!.call(request, signal); lifetime.signal.throwIfAborted();
      if (!view.current()) throw new Error('obsolete');
      const result = value.preview;
      if (!result || !isFileData(result.data) || !result.version || result.data.byteLength > FILE_PREVIEW_LIMITS.convertedPdfBytes) throw new Error('malformed');
      view.cwd = value.cwd ?? ''; return result;
    };
    const owner = new PreviewContentOwner({ current: () => !lifetime.signal.aborted && view.current(), immutable: false,
      page: async (offset, signal) => {
        const result = await read({ kind: 'preview', path, read: { kind: 'text', offset, limit: FILE_PREVIEW_LIMITS.pageLines } }, signal);
        if (result.offset !== offset || !Number.isSafeInteger(result.lines) || result.lines! < 0 || result.lines! > FILE_PREVIEW_LIMITS.pageLines || !result.eof && !result.lines || result.data.byteLength > FILE_PREVIEW_LIMITS.pageBytes) throw new Error('malformed');
        return { text: new TextDecoder('utf-8', { fatal: true }).decode(result.data), version: result.version, offset, lines: result.lines!, eof: result.eof };
      }, bytes: async (signal, mode) => {
        if (mode === 'geometry') return readGeometrySource(signal => {
          const open = view.preview!.call.openPreview; if (!open) throw new Error('Preview operation unavailable'); return open(path, signal);
        }, signal);
        const result = await read({ kind: 'preview', path, read: { kind: 'bytes' } }, signal);
        if (result.offset !== 0 || !result.eof || result.data.byteLength !== result.bytes || result.data.byteLength > FILE_PREVIEW_LIMITS.fileBytes) throw new Error('malformed');
        return result;
      }, geometry: path.toLowerCase().endsWith('.stl') ? (signal, consumer) => readGeometrySource(signal => {
        const open = view.preview!.call.openPreview; if (!open) throw new Error('Preview operation unavailable'); return open(path, signal);
      }, signal, consumer) : undefined, document: (_extension, signal) => read({ kind: 'office', path }, signal),
      probe: async signal => (await read({ kind: 'preview', path, read: { kind: 'bytes', range: { offset: 0, length: 1 } } }, signal)).version,
      observe: call.observe ? (signal, changed) => view.preview!.call.observe!(path, changed, signal) : undefined });
    view.preview = { call, path, owner, dispose: () => { lifetime.abort(); view.cache.release(owner); owner.dispose(); } };
  }
  view.preview.call = call;
  const owner = view.preview.owner, value = useSyncExternalStore(owner.subscribe, owner.getSnapshot), error = value.error;
  const failure = error === undefined ? undefined : documentFailure(error);
  const loaded = value.text !== undefined || value.data !== undefined || value.source !== undefined;
  const reading = useViewScroll(view.top, view.left, (top, left) => { view.top = top; view.left = left; }, `${mode}:${loaded}:${value.loadedLines}`), scroll = reading.ref;
  useEffect(() => () => { owner.deactivate(); view.cache.retain(owner); }, [owner, view]);
  useEffect(() => {
    if (mode === 'geometry' && !visible) return;
    view.cache.release(owner); owner.activate();
  }, [owner, view, mode, visible]);
  useEffect(() => { if (mode === 'geometry' && !visible) return; if (mode === 'geometry') preloadGeometry(path, nativeStep ? 'glb' : undefined); if (mode) owner.ensure(mode === 'geometry' ? 'geometry' : mode === 'office' ? path.toLowerCase().endsWith('.docx') ? 'docx' : 'pptx' : loadsBytes(mode) ? 'bytes' : 'pages', Math.max(view.document?.textLoadedLines ?? 0, view.line ?? 0)); }, [owner, mode, path, nativeStep, visible]);
  useLayoutEffect(() => {
    const el = scroll.current;
    if (!el || view.line === undefined || !['code', 'text'].includes(mode) || !value.page?.eof && value.loadedLines < view.line) return;
    const row = mode === 'text' ? el.querySelector<HTMLElement>(`[data-textpreview-line="${view.line}"]`) : el.querySelectorAll<HTMLElement>('pre .line').item(view.line - 1);
    if (!row) return;
    el.scrollTop += row.getBoundingClientRect().top - el.getBoundingClientRect().top;
    view.top = el.scrollTop; view.line = undefined;
  }, [view, loaded, mode, value.loadedLines, value.text]);
  useLayoutEffect(() => {
    const node = scroll.current; if (!node || mode !== 'code') return;
    const changed = () => {
      reading.onPosition(node);
      if (value.page && !value.page.eof && !value.loading && error === undefined && node.scrollHeight - node.scrollTop - node.clientHeight < 160) owner.more();
    };
    node.addEventListener('scroll', changed); return () => node.removeEventListener('scroll', changed);
  }, [mode, loaded, value.page, value.loading, error, owner]);
  useEffect(() => { if (value.text !== undefined) view.document = { ...view.document, textLoadedLines: value.loadedLines }; }, [view, value.text, value.loadedLines]);
  const [lifetime] = useState(() => new AbortController());
  useEffect(() => () => lifetime.abort(), [lifetime]);
  const bytes = value.data ?? new Uint8Array();
  const fullPath = view.cwd ? `${view.cwd.replace(/\/$/, '')}/${path}` : path;
  const more = value.page && !value.page.eof && <Button disabled={value.loading} onClick={() => owner.more()}>{tx(value.loading ? 'artifacts:document.loading' : 'artifacts:artifact-preview.load-more')}</Button>;
  return <PreviewFrame path={fullPath} data-workbench-file={path} navigator={navigator} tools={<><ViewerMenu choices={viewersForPath(path)} mode={mode} select={next => { view.mode = next; setMode(next); }}/><button hidden={mode !== 'text' && mode !== 'code'} type="button" className={workbenchFilesCss.tool} aria-label={tx('artifacts:artifact-preview.wrap-lines')} aria-pressed={wrap} title={tx('artifacts:artifact-preview.wrap-lines')} onClick={() => { view.wrap = !wrap; setWrap(!wrap); }}><IconWrapLinesOutline16/></button><Reload reload={() => owner.refresh()}/><OpenFileApp call={call} path={path} directory={false}/>{tools}</>}>
    {failure !== undefined && <div className={workbenchFilesCss.noteCls} role="alert"><p>{tx(`artifacts:document.${failure}`)}</p>{!['source_missing','source_unavailable','authorization_revoked','obsolete'].includes(failure) && !(failure === 'too_large' && value.text === undefined) && <Button onClick={() => owner.retry()}>{tx('artifacts:artifact-preview.retry-preview')}</Button>}</div>}
    {mode !== 'geometry' && !owner.automaticRefresh && <p className={workbenchFilesCss.noteCls} role="note">{tx('artifacts:document.manual-refresh')}</p>}
    {value.text === '' && value.page?.eof && <p className={workbenchFilesCss.noteCls}>{tx('artifacts:document.empty')}</p>}
    {!mode ? <p className={workbenchFilesCss.noteCls}>{tx('artifacts:artifact-preview.this-artifact-has-no-supported-inline-viewer')}</p> : !loaded ? error === undefined && <LoadingIndicator label={mode === 'geometry' && value.loading ? <GeometryLoading stage="reading"/> : tx('artifacts:workbench.loading')}/> : mode !== 'text' && mode !== 'code' ? <div ref={scroll} className={workbenchFilesCss.document} onScroll={reading.onScroll}><DocumentBody key={mode} visible={visible} call={call} onOpen={onOpen} mode={mode} text={value.text ?? ''} bytes={bytes} path={path} view={view} signal={lifetime.signal} retry={() => owner.retry()}/>{more}</div> : mode === 'code' ? <div className={workbenchFilesCss.renderer} data-wrap={wrap}><CodeBlock className={workbenchFilesCss.code} contentRef={scroll} code={value.text ?? ''} lang={languageForPath(path)} lineNumbers copyLabel={tx('common:search-block.copy')} copiedLabel={tx('common:search-block.copied')} toolbarLabel={tx('artifacts:workbench.code')}/>{more}</div> : <div ref={scroll} className={workbenchFilesCss.plainText} data-wrap={wrap} onScroll={event => {
      const node = event.currentTarget; reading.onScroll(event);
      if (value.page && !value.page.eof && !value.loading && error === undefined && node.scrollHeight - node.scrollTop - node.clientHeight < 160) owner.more();
    }}><TextLines text={value.text ?? ''}/>{more}</div>}
  </PreviewFrame>;
}
export function OpenFileApp({ call, path, directory }: { call: WorkbenchCall; path: string; directory: boolean }) {
  const tx = useTranslation();
  const [apps, setApps] = useState<DesktopApplication[]>([]), [selected, setSelected] = useState<string>(), [menu, setMenu] = useState(false), [error, setError] = useState(''), [busy, setBusy] = useState(false);
  const live = useRef(true), pending = useRef(false);
  useEffect(() => { live.current = true; const abort = new AbortController(); void call({ kind: 'applications' }, abort.signal).then(result => {
    if (!abort.signal.aborted) setApps(result.applications?.available ? result.applications.applications.filter(app => app.id !== 'terminal') : []);
  }, cause => { if (!abort.signal.aborted) setError(String(cause)); }); return () => { live.current = false; abort.abort(); }; }, [call]);
  const app = apps.find(app => app.id === selected) ?? apps.find(app => app.id === 'files');
  const label = app?.id === 'code' ? tx('artifacts:workbench.open-with', { p0: app.label }) : tx(directory ? 'agent:desktop.open' : 'artifacts:workbench.open-file-location');
  const launch = async (id = app?.id) => {
    if (!id || id === 'terminal' || pending.current) return;
    pending.current = true; setBusy(true); setError('');
    try { await call({ kind: 'open', path, directory, application: id }); }
    catch (cause) { if (live.current) setError(String(cause)); }
    finally { pending.current = false; if (live.current) setBusy(false); }
  };
  return <div className={workbenchFilesCss.openApp}>
    <Menu open={menu} onClose={() => setMenu(false)} align="end" dense autoFocus items={apps.map(a => ({ id: a.id, label: a.label }))} selectedId={app?.id} onSelect={id => { setSelected(id); setMenu(false); void launch(id as 'files' | 'code'); }} anchor={<div className={workbenchFilesCss.split}>
      <button type="button" disabled={!app || busy} aria-label={label} title={label} onClick={() => void launch()}>{app?.id === 'code' ? <IconCodeOutline16/> : <IconFolderOpenOutline16/>}</button><button type="button" disabled={!apps.length || busy} aria-label={tx(directory ? 'agent:desktop.choose' : 'artifacts:workbench.choose-application')} aria-haspopup="menu" aria-expanded={menu} onClick={() => setMenu(!menu)}><IconChevronDownOutline14 size={10}/></button>
    </div>}/>{error && <span role="alert" className={workbenchFilesCss.launchError}>{error}</span>}
  </div>;
}
