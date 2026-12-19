/* Copyright (c) 2026 DeepSeek. MIT. Harness guide and DockLayout port; see PROVENANCE.md. */
import { LoadingIndicator } from '../../presentation/primitives/LoadingIndicator';
import { PreviewFrame } from '../../presentation/right-panel/PreviewFrame';
import { Button } from '../../components/ui/button';
import { WorkspaceHostError } from '../../../shared/workspaces/host';
import { documentFailure } from './documents/errors';
import { randomUuid } from '../../../../protocol/app-server/random';
import { lazy, Suspense, useMemo, useEffect, useImperativeHandle, useLayoutEffect, type ReactNode, type Ref, useRef, useState, useSyncExternalStore } from 'react';
import type { ProductHostWorkspaces, WorkspaceAuthorityScope, WorkspaceCatalog } from '../../../shared/workspaces/host';
import type { WorkbenchRequest, WorkbenchTerminal, WorkbenchTarget } from '../../../shared/workspaces/workbench';
import { useTranslation } from '../../locale/react';
import { WorkspaceFile, WorkspaceFiles, OpenFileApp, fileTabView } from './WorkbenchFiles';
import { WorkbenchFileNavigator } from './WorkbenchNavigator';
import { viewersForPath } from './workbench-documents/definitions';
import { FileTypeIcon } from '../../presentation/primitives/FileTypeIcon';
import { IconPanelLeftOutline16, IconChevronDownOutline14, IconAgentPresetOutline16, IconClockOutline16, IconQuestionOutline14 } from '../../presentation/primitives/icons';
import { Menu } from '../../presentation/primitives/Menu';
import { Tooltip } from '../../presentation/primitives/Tooltip';
import { observeComposition } from '../../presentation/primitives/keyboard-composition';
import { CompassGlyph, GuideArtworkFiles, PluginArtworkTerminal, TerminalIcon, FullscreenGlyph, ExitFullscreenGlyph } from './WorkbenchIcons';
import { readSidebarLayout, writeSidebarLayout } from './workbench-persistence';
import { DockController } from '../../presentation/dockkit/engine/controller';
import { DockLayout } from '../../presentation/dockkit/components/DockSurface';
import { dockkitCss } from '../../presentation/dockkit/components/dockkitCss';
import { dockPaneIds, findTabPane, getPane } from '../../presentation/dockkit/engine/tree';
import type { LayoutState, PaneId, TabId, TabRecord } from '../../presentation/dockkit/contract/types';
import type { DockIntents } from '../../presentation/dockkit/contract/adapter';
import { workbenchCss } from '../../presentation/right-panel/workbenchCss';
import sidebarRightFlashCss from '../../presentation/right-panel/sidebarRightFlash.module.css';
import { previewDemands } from '../../client/session-files';
import type { WorkbenchCall } from './WorkbenchFiles';
import { PREVIEW_POLICY } from '../../client/preview-policy';
import type { WorkbenchPreviewRetention, ToolFileSource } from '../workbench-previews';
import { ChangesReview } from './ChangesReview';
import type { ChangesReviewRequest } from '../changes-review';
const TerminalView = lazy(() => import('./WorkbenchTerminal'));
const guideTab = (id: TabId): TabRecord => ({id,kind:'start',contentId:`start:${id}`,title:''});
export interface WorkbenchHandle { openSideQuestion(): void; openFile(path: string, line?: number, tool?: ToolFileSource): Promise<boolean>; openAgent(id: string, title: string): void; openChanges(request:ChangesReviewRequest):void; openTask(id: string, title: string): void }
export function Workbench({ renderSideQuestion, renderAgent, renderTask, renderTaskTitle, fileRef, host, previews, scope, target, active = true, visible, floatingVisible, fullscreen, toggleFullscreen, closePanel }: {
  renderSideQuestion?: (visible: boolean) => ReactNode; renderAgent?: (id: string, visible: boolean) => ReactNode; renderTask?: (id: string) => ReactNode; renderTaskTitle?: (id: string, fallback: string) => ReactNode; fileRef?: Ref<WorkbenchHandle>; host: ProductHostWorkspaces; previews: WorkbenchPreviewRetention; scope?: WorkspaceAuthorityScope & Pick<WorkspaceCatalog, 'nativeStepPreview'>; target?: WorkbenchTarget; active?: boolean; visible: boolean; floatingVisible: boolean; fullscreen: boolean; toggleFullscreen: () => void; closePanel: (resetPresentation?: boolean) => void;
}) {
  const tx = useTranslation();
  const session = target && 'session_id' in target ? target : undefined;
  const workspace = target && 'workspace_id' in target ? target.workspace_id : undefined;
  const storageKey = JSON.stringify([scope?.endpoint,scope?.authorityId,session?.session_id,session?.active_node,...(workspace ? [workspace] : [])]);
  const [dock] = useState(() => new DockController({makeInitialTab:guideTab,makePaneTab:guideTab,settle:true,restored:readSidebarLayout(storageKey)}));
  const {state} = useSyncExternalStore(dock.subscribe,dock.getSnapshot,dock.getSnapshot);
  useEffect(() => {
    const minted = Math.max(0,...Object.keys(state.nodes).concat(Object.keys(state.tabs)).map(id=>Number(id.replace(/^[a-z]+/,''))));
    writeSidebarLayout(storageKey,{layout:state,minted,history:{entries:[],cursor:0}});
  },[state,storageKey]);
  const root = useRef<HTMLDivElement>(null);
  const flashSerial = useRef(0);
  const flashCleanup = useRef<(() => void) | undefined>(undefined);
  useEffect(() => () => { flashCleanup.current?.(); }, []);
  const flashPane = (paneId: PaneId) => {
    const pane = root.current?.querySelector<HTMLElement>(`[data-dockkit-pane="${paneId}"], [data-dockkit-float="${paneId}"]`);
    if (!pane) return;
    flashCleanup.current?.();
    let started: string | undefined;
    const clear = () => {
      pane.removeEventListener('animationstart', onStart);
      pane.removeEventListener('animationend', onEnd);
      pane.removeEventListener('animationcancel', onEnd);
      delete pane.dataset.sidebarRightFlash;
      if (flashCleanup.current === clear) flashCleanup.current = undefined;
    };
    const onStart = (event: AnimationEvent) => { if (event.target === pane) started = event.animationName; };
    const onEnd = (event: AnimationEvent) => { if (event.target === pane && event.animationName === started) clear(); };
    flashSerial.current += 1;
    pane.dataset.sidebarRightFlash = flashSerial.current % 2 === 0 ? 'even' : 'odd';
    pane.addEventListener('animationstart', onStart);
    pane.addEventListener('animationend', onEnd);
    pane.addEventListener('animationcancel', onEnd);
    flashCleanup.current = clear;
  };
  const focusRequest = useRef<{ paneId: PaneId; origin: Element | null; onRemoval?: boolean } | undefined>(undefined);
  const room = useRef<ReadonlyMap<PaneId, { row: boolean }>>(new Map());
  useLayoutEffect(() => {
    const request = focusRequest.current;
    if (!request) return;
    focusRequest.current = undefined;
    if (request.onRemoval && request.origin?.isConnected) return;
    if (document.activeElement !== request.origin && document.activeElement !== document.body) return;
    const panes = [...root.current?.querySelectorAll<HTMLElement>('[data-dockkit-pane], [data-dockkit-float]') ?? []]
      .filter(pane => !pane.closest('[hidden], [aria-hidden="true"], [inert]') && pane.checkVisibility());
    const pane = panes.find(pane => (pane.dataset.dockkitPane ?? pane.dataset.dockkitFloat) === request.paneId)
      ?? panes.find(pane => pane.hasAttribute('data-dockkit-pane-active') || pane.hasAttribute('data-dockkit-float-active')) ?? panes[0];
    pane?.focus({ preventScroll: true });
  }, [state, visible, floatingVisible]);
  const retained = useMemo(() => previews.acquire(scope, target), [previews, storageKey]);
  const views = retained.views, cache = previews.cache;
  useEffect(() => () => { if (retained.current()) for (const view of retained.views.values()) if (view.preview) { view.preview.owner.deactivate(); cache.retain(view.preview.owner); } }, [retained, cache]);
  useEffect(() => { for (const [id, view] of views) if (!state.tabs[id]) { view.preview?.dispose(); views.delete(id); } }, [state.tabs, views]);
  const references = useRef(new Map<string, { tool?: ToolFileSource; line?: number; failure?: ReturnType<typeof documentFailure> | 'outside_workspace'; call?: WorkbenchCall }>());
  const reviews = useRef(new Map<string,ChangesReviewRequest>());
  useEffect(() => {
    const contentIds = new Set(Object.values(state.tabs).map(tab => tab.contentId));
    for (const id of references.current.keys()) if (!contentIds.has(id)) references.current.delete(id);
    for (const id of reviews.current.keys()) if (!contentIds.has(id)) reviews.current.delete(id);
  }, [state.tabs]);
  const navigation = useRef(0);
  const viewFor = (id:TabId) => { let view=views.get(id); if(!view) {view=fileTabView(cache, retained.current);views.set(id,view);}return view; };
  const navigatorFor = (id: PaneId) => {
    let navigator = retained.navigators.get(id);
    if (!navigator) { navigator = { open: false, width: 260, view: fileTabView(cache, retained.current) }; retained.navigators.set(id, navigator); }
    return navigator;
  };
  useEffect(() => { for (const id of retained.navigators.keys()) if (!state.nodes[id]) retained.navigators.delete(id); }, [retained, state.nodes]);
  const [terminals,setTerminals] = useState<WorkbenchTerminal[]>([]), [shells,setShells] = useState<string[]>([]);
  const [shell,setShell] = useState(''),[error,setError] = useState(''),[busy,setBusy] = useState(false),[menu,setMenu] = useState<PaneId>();
  const pendingCreate = useRef<{id:string;shell:string}|null>(null), lifetime=useRef<AbortController|null>(null);
  useEffect(()=>{lifetime.current=new AbortController();return()=>lifetime.current?.abort();},[]);
  useEffect(()=>dock.setExpanded(visible),[dock,visible]);
  const call=useMemo<WorkbenchCall>(() => {
    const call: WorkbenchCall = async (request:WorkbenchRequest,signal?:AbortSignal) => {
      if(!host.workbench || !scope || !target) throw new Error('preview_unavailable');
      const active = signal ?? lifetime.current?.signal ?? new AbortController().signal;
      const work = () => host.workbench!(scope,{target,request},active);
      if (request.kind === 'office') { const demand = previewDemands(host, scope); return demand.documents.run(active, () => demand.privateReads.run(active, work)); }
      return request.kind === 'preview' ? previewDemands(host, scope).privateReads.run(active, work) : work();
    };
    call.nativeStepPreview = scope?.nativeStepPreview === true;
    if (host.openWorkspacePreview && scope && target) call.openPreview = async (path, signal) => {
      const demand = previewDemands(host, scope);
      const operation = await demand.privateReads.run(signal, () => host.openWorkspacePreview!(scope, { target, request: { kind: 'preview', path, read: { kind: 'bytes', range: { offset: 0, length: 1 } } } }, signal));
      return { ...operation,
        read: (range, active = signal) => demand.privateReads.run(active, () => operation.read(range, active)),
        close: () => signal.aborted ? operation.close() : demand.privateReads.run(signal, () => operation.close()),
      };
    };
    if (host.observeWorkspaceFile && scope && target) call.observe = (path, changed, signal) => previewDemands(host, scope).privateReads.run(signal, () => host.observeWorkspaceFile!(scope, { target, request: { kind: 'preview', path, read: { kind: 'bytes', range: { offset: 0, length: 1 } } } }, changed, signal));
    return call;
  },[host,scope?.authorityId,scope?.endpoint,scope?.nativeStepPreview,session?.session_id,session?.active_node,workspace]);
  const available=!!host.workbench && !!scope && !!target;
  const open=(paneId:PaneId,tab:{kind:string;path?:string;id?:string;title?:string},replace = false)=>{
    const before=dock.getSnapshot().state;
    const pane=getPane(before,paneId), active=pane.activeTabId && before.tabs[pane.activeTabId];
    const replacing = !!active && (pane.host === 'float' || replace && active.kind === 'file');
    const files = Object.values(before.tabs).filter(existing => existing.kind === 'file');
    const contentId=tab.kind==='file' ? tab.id ?? `file:${tab.path}` : tab.kind==='files' ? `files:${paneId}` : tab.id ?? randomUuid();
    const reusesFile = !replacing && files.some(existing => existing.contentId === contentId);
    if (tab.kind === 'file' && !(replacing && active.kind === 'file') && !reusesFile && files.length >= PREVIEW_POLICY.tabsPerSession) { setError(tx('artifacts:workspace.limit-tabs')); return; }
    navigation.current++;
    if (!replace || !navigatorFor(paneId).open) focusRequest.current = { paneId, origin: document.activeElement };
    if (replacing) return dock.replaceContent(active.id, { kind: tab.kind, contentId, title: tab.title ?? tab.path ?? '' });
    else {
      const existing = Object.values(before.tabs).find(candidate => candidate.kind === tab.kind && candidate.contentId === contentId);
      const existingPane = existing ? findTabPane(before, existing.id) : undefined;
      const alreadyShown = !!existing && !!existingPane && existingPane.activeTabId === existing.id && (existingPane.host === 'float' ? floatingVisible : visible && before.expanded);
      const opened = dock.openContent({paneId,kind:tab.kind,contentId,title:tab.title ?? tab.path ?? ''});
      if(active && active.id !== opened && active.kind==='start') dock.closeTab(active.id);
      if (alreadyShown && existingPane) flashPane(existingPane.id);
      return opened;
    }
  };
  const openSideQuestion = (paneId = dock.activeDockPaneId()) => { if (renderSideQuestion) open(paneId, { kind: 'btw', id: 'btw', title: tx('agent:btw.title') }); };
  const focusFile = (id: TabId, path: string, line?: number) => {
    if (line === undefined) return;
    const view = viewFor(id), viewers = viewersForPath(path);
    view.mode = viewers.includes('code') ? 'code' : viewers.includes('text') ? 'text' : viewers[0];
    view.document = { ...view.document, textLoadedLines: undefined, textFirstLine: undefined };
    view.line = line; view.focusRevision = (view.focusRevision ?? 0) + 1;
    setFileFocus(n => n + 1);
  };
  const openWorkspaceFile = async (path: string, line?: number, tool?: ToolFileSource) => {
    setError('');
    const paneId = dock.activeDockPaneId();
    const reference = `reference:${JSON.stringify([path, tool])}`;
    const existing = Object.values(dock.getSnapshot().state.tabs).find(tab => tab.kind === 'file' && tab.contentId === `file:${path}`);
    if (existing) {
      open(paneId, { kind: 'file', path });
      focusFile(existing.id, path, line);
      return true;
    }
    const files = Object.values(dock.getSnapshot().state.tabs).filter(tab => tab.kind === 'file');
    if (files.length >= PREVIEW_POLICY.tabsPerSession && !files.some(tab => tab.contentId === reference)) {
      const ticket = ++navigation.current;
      const resolved = await call({ kind: 'resolve', path }, lifetime.current?.signal).catch(() => undefined);
      if (ticket !== navigation.current || dock.getSnapshot().state.activePaneId !== paneId || !retained.current() || lifetime.current?.signal.aborted) return false;
      const match = resolved?.path && files.find(tab => tab.contentId === `file:${resolved.path}`);
      if (match && dock.getSnapshot().state.tabs[match.id]) {
        dock.focusTab(match.id);
        focusFile(match.id, match.title, line);
        return true;
      }
      setError(tx('artifacts:workspace.limit-tabs'));
      return false;
    }
    const id = open(paneId, { kind: 'file', path, id: reference });
    if (!id) return false;
    const previous = references.current.get(reference);
    if (previous?.call) {
      const owner = views.get(id)?.preview?.owner;
      const snapshot = owner?.getSnapshot();
      if (!snapshot?.loading && (snapshot?.mode === 'docx' || snapshot?.mode === 'pptx')) owner?.refresh();
      focusFile(id, path, line);
      return true;
    }
    const pending = { line, tool };
    references.current.set(reference, pending);
    setFileFocus(n => n + 1);
    const signal = lifetime.current?.signal;
    const admitted = () => {
      if (signal?.aborted || references.current.get(reference) !== pending || !dock.getSnapshot().state.tabs[id]) return false;
      const current = dock.getSnapshot().state;
      const selected = getPane(current, current.activePaneId).activeTabId === id;
      if (selected && retained.current()) return true;
      dock.closeTab(id);
      return false;
    };
    try {
      const result = await call({ kind: 'resolve', path }, signal);
      if (!result.path) throw new Error('source_unavailable');
      if (!admitted()) return false;
      const contentId = `file:${result.path}`;
      const canonical = Object.values(dock.getSnapshot().state.tabs).find(tab => tab.kind === 'file' && tab.contentId === contentId);
      if (canonical) {
        dock.closeTab(id);
        dock.focusTab(canonical.id);
        focusFile(canonical.id, result.path, line);
      } else {
        focusFile(dock.replaceContent(id, { kind: 'file', contentId, title: result.path }), result.path, line);
      }
      return true;
    } catch (cause) {
      if (!admitted()) return false;
      const kind = cause instanceof WorkspaceHostError ? cause.kind : undefined;
      if (tool && retained.toolFileReader && scope && (kind === 'outside_workspace' || kind === 'mapping_unavailable')) {
        const read = retained.toolFileReader(tool, path);
        const external: WorkbenchCall = async (request, active) => {
          if ((request.kind !== 'preview' && request.kind !== 'office') || request.path !== path || !active) throw new Error('preview_unavailable');
          const demand = previewDemands(host, scope);
          const work = () => demand.privateReads.run(active, () => read(request.kind === 'office' ? { kind: 'office' } : request.read, active));
          return { preview: await (request.kind === 'office' ? demand.documents.run(active, work) : work()) };
        };
        external.external = true;
        references.current.set(reference, { ...pending, call: external });
        focusFile(id, path, line);
        setFileFocus(n => n + 1);
        return true;
      }
      references.current.set(reference, { ...pending, failure: kind === 'outside_workspace' ? kind : documentFailure(cause) });
      setFileFocus(n => n + 1);
      return false;
    }
  };
  useImperativeHandle(fileRef, () => ({ openSideQuestion, openTask: (id, title) => open(dock.activeDockPaneId(), { kind: 'schedule', id, title }), openChanges: request => {
    const id = `changes:${request.target.attachment_id}:${request.attemptId}`;
    reviews.current.set(id, request);
    const title = request.turn != null
      ? tx('artifacts:changes.review-title', { turn: request.turn })
      : tx('artifacts:changes.title', { count: request.summary.total });
    open(dock.activeDockPaneId(), { kind: 'changes', id, title });
    setFileFocus(value=>value+1);
  }, openAgent: (id, title) => open(dock.activeDockPaneId(), { kind: 'subagent', id, title }), openFile: openWorkspaceFile }));
  const [, setFileFocus] = useState(0);
  useEffect(()=>{
    if(!active || !visible || !available) return;
    const abort=new AbortController();
    void call({kind:'terminals'},abort.signal).then(value=>{
      if(abort.signal.aborted)return;
      for(const tab of Object.values(dock.getSnapshot().state.tabs)) if(tab.kind==='terminal' && !value.terminals?.some(t=>t.id===tab.contentId))dock.closeTab(tab.id);
      if(!Object.keys(dock.getSnapshot().state.tabs).length)dock.addTab(dock.activeDockPaneId());
      setTerminals(value.terminals ?? []);setShells(value.shells ?? []);setShell(old=>old || value.shells?.[0] || '');
      const focused = getPane(dock.getSnapshot().state,dock.activeDockPaneId()).activeTabId;
      for(const terminal of value.terminals ?? []) if(!Object.values(dock.getSnapshot().state.tabs).some(tab=>tab.contentId===terminal.id))
        dock.openContent({kind:'terminal',contentId:terminal.id,title:terminal.shell.split('/').at(-1) ?? ''});
      if(focused && dock.getSnapshot().state.tabs[focused])dock.focusTab(focused);
    },cause=>{if(!abort.signal.aborted)setError(String(cause));});
    return()=>abort.abort();
  },[call,active,visible,available,dock]);
  const create=async(paneId:PaneId,selectedShell=shell)=>{
    if(busy || !selectedShell)return;
    const admittedNavigation = ++navigation.current;
    setBusy(true);setError('');const pending=pendingCreate.current ??= {id:randomUuid(),shell:selectedShell};
    try {const value=await call({kind:'create',...pending});if(!lifetime.current?.signal.aborted){pendingCreate.current=null;setTerminals(value.terminals ?? []);
      if(navigation.current === admittedNavigation) open(paneId,{kind:'terminal',id:pending.id});
      else {
        // A newer file/tab selection owns focus even when PTY creation finishes later.
        const current=dock.getSnapshot().state;
        const focused=getPane(current,current.activePaneId).activeTabId;
        dock.openContent({kind:'terminal',contentId:pending.id,title:pending.shell.split('/').at(-1) ?? ''});
        if(focused)dock.focusTab(focused);
      }}}
    catch(cause){if(!lifetime.current?.signal.aborted)setError(String(cause));}
    finally{if(!lifetime.current?.signal.aborted)setBusy(false);}
  };
  const canSplitPane = (id: PaneId) => dockPaneIds(dock.getSnapshot().state).length < 2 && room.current.get(id)?.row !== false;
  const splitPane = (id: PaneId) => {
    if (!canSplitPane(id)) return;
    const origin = document.activeElement;
    dock.splitPane(id);
    focusRequest.current = { paneId: dock.getSnapshot().state.activePaneId, origin };
  };
  const close=async(id:TabId)=>{
    const before=dock.getSnapshot().state, tab=before.tabs[id];
    if(!tab || !canCloseTab(before,id))return;
    const pane = findTabPane(before,id), origin = document.activeElement;
    const keepFocus = root.current?.contains(origin) || origin?.closest('[data-dockkit-tab-menu]');
    try {
      if(tab.kind==='terminal'){const value=await call({kind:'close',id:tab.contentId});if(lifetime.current?.signal.aborted)return;setTerminals(value.terminals ?? []);}
      const current = dock.getSnapshot().state;
      if (!current.tabs[id]) return;
      const lastDocked = soleDockedTab(current,id);
      if (lastDocked) dock.setExpanded(false);
      if (keepFocus) focusRequest.current = { paneId: pane.id, origin };
      dock.closeTab(id);views.get(id)?.preview?.dispose();views.delete(id);
      if(lastDocked){dock.setMode('push');closePanel(true);}
      else if (!visible && !dock.getSnapshot().state.floats.length) closePanel();
    }catch(cause){if(!lifetime.current?.signal.aborted)setError(String(cause));}
  };
  const arrive = (id: TabId, paneId: PaneId, move: () => void) => {
    const current=dock.getSnapshot().state, tab=current.tabs[id], origin=document.activeElement, retainFocus=root.current?.contains(origin);
    const existing=['start','files'].includes(tab.kind) ? getPane(current,paneId).tabs.find(other=>other!==id && current.tabs[other].kind===tab.kind) : undefined;
    if(existing){dock.closeTab(id);views.get(id)?.preview?.dispose();views.delete(id);dock.focusTab(existing);}else move();
    if(retainFocus)focusRequest.current={paneId:dock.getSnapshot().state.activePaneId,origin,onRemoval:true};
  };
  const intents:DockIntents={
    focusTab:id=>{navigation.current++;dock.focusTab(id);},focusPane:id=>dock.focusPane(id),
    splitPane,
    addTab:id=>{navigation.current++;focusRequest.current={paneId:id,origin:document.activeElement};const pane=getPane(dock.getSnapshot().state,id);const guide=pane.tabs.find(t=>dock.getSnapshot().state.tabs[t].kind==='start');if(guide)dock.focusTab(guide);else dock.addTab(id);},
    closeTab:id=>{void close(id);}, duplicateTab:id=>dock.duplicateTab(id),
    floatTab:(id,rect)=>{const origin=document.activeElement,retainFocus=root.current?.contains(origin),paneId=dock.floatTab(id,rect);if(retainFocus)focusRequest.current={paneId,origin,onRemoval:true};},
    unfloatPane:id=>{const origin=document.activeElement,pane=dock.activeDockPaneId(),tab=getPane(dock.getSnapshot().state,id).tabs[0]!;focusRequest.current={paneId:pane,origin};arrive(tab,pane,()=>dock.unfloatPane(id));},placeTab:(id,p,index)=>arrive(id,p,()=>dock.placeTab(id,p,index)),
    dropTab:(id,p,zone)=>{if(zone==='center')arrive(id,p,()=>dock.dropTab(id,p,zone));else if(canSplitPane(p)){const origin=document.activeElement,retainFocus=root.current?.contains(origin);dock.dropTab(id,p,zone);if(retainFocus)focusRequest.current={paneId:dock.getSnapshot().state.activePaneId,origin,onRemoval:true};}},
    moveFloat:(id,x,y)=>dock.moveFloat(id,x,y),resizeFloat:(id,rect)=>dock.resizeFloat(id,rect),resizeSplit:(id,sizes)=>dock.resizeSplit(id,sizes),
  };
  useEffect(()=>{
    if(!active || !visible && !floatingVisible)return;
    const composition=observeComposition(document);
    const key=(e:KeyboardEvent)=>{
      if(e.defaultPrevented||composition.guards(e)||document.querySelector('[role="dialog"][aria-modal="true"], [role="menu"]'))return;
      const focused = document.activeElement?.closest<HTMLElement>('[data-dockkit-pane], [data-dockkit-float]');
      if (focused && root.current?.contains(focused)) {
        const paneId=(focused.dataset.dockkitPane ?? focused.dataset.dockkitFloat) as PaneId;
        const pane=getPane(dock.getSnapshot().state,paneId);
        const primary=isMac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
        if (primary && !e.shiftKey) {
          if (!e.altKey && e.code==='Backslash' && pane.host==='dock') { e.preventDefault(); if(!e.repeat)splitPane(paneId); return; }
          if (e.altKey && e.code==='Enter' && pane.host==='dock') { e.preventDefault(); if(!e.repeat)toggleFullscreen(); return; }
          if (e.altKey && e.code==='KeyW' && pane.activeTabId) { e.preventDefault(); if(!e.repeat){if(canCloseTab(dock.getSnapshot().state,pane.activeTabId))void close(pane.activeTabId);else closePanel();} return; }
        }
      }
      if(!visible||!available)return;
      if(e.ctrlKey&&!e.altKey&&!e.metaKey&&e.code==='Backquote'){e.preventDefault();void create(dock.activeDockPaneId());}
      if(e.altKey&&(e.metaKey||e.ctrlKey)&&e.code==='KeyP'){e.preventDefault();open(dock.activeDockPaneId(),{kind:'files'});}
    };
    window.addEventListener('keydown',key,true);return()=>{window.removeEventListener('keydown',key,true);composition.dispose();};
  });
  const isMac=/Mac/.test(navigator.platform);
  const title=(tab:TabRecord)=>tab.kind==='btw'?tx('agent:btw.title'):tab.kind==='changes'||tab.kind==='subagent'||tab.kind==='schedule'?tab.title:tab.kind==='file'?tab.title.split('/').at(-1):tab.kind==='terminal'?terminals.find(t=>t.id===tab.contentId)?.shell.split('/').at(-1) ?? tab.title:tx(tab.kind==='start'?'artifacts:workbench.start':'artifacts:workbench.file-tab');
  const residency = useRef<{ owner: typeof retained; ids: TabId[] }>({ owner: retained, ids: [] });
  if (residency.current.owner !== retained) residency.current = { owner: retained, ids: [] };
  const selectedFiles = Object.values(state.tabs).filter(tab => {
    const pane = findTabPane(state, tab.id);
    if (tab.kind !== 'file' || pane.activeTabId !== tab.id) return false;
    const geometry = (views.get(tab.id)?.mode ?? viewersForPath(tab.title)[0]) === 'geometry';
    return pane.host === 'float' ? floatingVisible : geometry ? visible && state.expanded : visible || floatingVisible;
  }).sort((left, right) => Number(findTabPane(state, right.id).id === state.activePaneId) - Number(findTabPane(state, left.id).id === state.activePaneId)).slice(0, PREVIEW_POLICY.activeBodies);
  const selectedFileIds = new Set(selectedFiles.map(tab => tab.id));
  const visibleFileIds = new Set(selectedFiles.filter(tab => {
    const pane = findTabPane(state, tab.id);
    return active && (pane.host === 'float' ? floatingVisible : visible && state.expanded);
  }).map(tab => tab.id));
  const hasVisibleSurface = visible || floatingVisible && state.floats.length > 0;
  const mountedFileIds = new Set([
    ...selectedFileIds,
    ...(hasVisibleSurface ? residency.current.ids.filter(id => {
      const tab = state.tabs[id];
      return tab?.kind === 'file' && !selectedFileIds.has(id) && (views.get(id)?.mode ?? viewersForPath(tab.title)[0]) === 'geometry';
    }) : []),
  ].slice(0, PREVIEW_POLICY.activeBodies));
  residency.current.ids = [...mountedFileIds];
  const closeMany = async (ids: readonly TabId[]) => {
    for (const id of ids) {
      const tab = dock.getSnapshot().state.tabs[id];
      if (!tab) continue;
      if (tab.kind === 'terminal') await close(id);
      else void close(id);
    }
  };
  const renderTabMenuItems = (tab: TabRecord, dismiss: () => void) => {
    const current = dock.getSnapshot().state;
    if (!current.tabs[tab.id]) return null;
    const pane = findTabPane(current, tab.id);
    const index = pane.tabs.indexOf(tab.id);
    const others = pane.tabs.filter(id => id !== tab.id && canCloseTab(current, id));
    const right = index < 0 ? [] : pane.tabs.slice(index + 1).filter(id => canCloseTab(current, id));
    if (!canCloseTab(current, tab.id) && others.length === 0) return null;
    return <>
      <button type="button" role="menuitem" className={dockkitCss.menuItem} disabled={others.length === 0} data-dockkit-menu-close-others
        onClick={() => { dismiss(); void closeMany(others); }}>
        <span className={dockkitCss.menuItemIcon} aria-hidden="true" />
        <span className={dockkitCss.menuItemLabel}>{tx('artifacts:workbench.close-others')}</span>
      </button>
      {right.length > 0 && <button type="button" role="menuitem" className={dockkitCss.menuItem} data-dockkit-menu-close-right
        onClick={() => { dismiss(); void closeMany(right); }}>
        <span className={dockkitCss.menuItemIcon} aria-hidden="true" />
        <span className={dockkitCss.menuItemLabel}>{tx('artifacts:workbench.close-right')}</span>
      </button>}
    </>;
  };
  const body=(tab:TabRecord)=>{
    const pane=findTabPane(state,tab.id);
    const reference = references.current.get(tab.contentId);
    if (tab.kind === 'file' && tab.contentId.startsWith('reference:')) {
      if (!mountedFileIds.has(tab.id)) return <p role="status">{tx('artifacts:document.capacity')}</p>;
      if (reference?.call) return <WorkspaceFile key={viewFor(tab.id).focusRevision} path={tab.title} call={reference.call}
        view={viewFor(tab.id)} visible={visibleFileIds.has(tab.id)} onOpen={path => { void openWorkspaceFile(path); }}/>;
      return <PreviewFrame path={tab.title} data-workbench-file={tab.title}>
        {reference?.failure ? <div className={workbenchCss.notice} role="alert">
          <p>{tx(`artifacts:document.${reference.failure}`)}</p>
          <Button variant="ghost" onClick={() => { void openWorkspaceFile(tab.title, reference.line, reference.tool); }}>{tx('artifacts:artifact-preview.retry-preview')}</Button>
        </div> : <LoadingIndicator label={tx('artifacts:workbench.loading')}/>}
      </PreviewFrame>;
    }
    return <div className={workbenchCss.body}>
    {tab.kind==='btw' ? renderSideQuestion?.(active && pane.activeTabId === tab.id && state.activePaneId === pane.id && (pane.host === 'float' ? floatingVisible : visible && state.expanded)) : tab.kind==='schedule' ? renderTask?.(tab.contentId) : tab.kind==='changes' ? (reviews.current.has(tab.contentId) && <ChangesReview request={reviews.current.get(tab.contentId)!} visible={active && pane.activeTabId===tab.id && (pane.host==='float'?floatingVisible:visible)} onOpenFile={available ? path => { void openWorkspaceFile(path); } : undefined} fileActions={available ? path => <OpenFileApp call={call} path={path} directory={false}/> : undefined}/>) : tab.kind==='subagent'?renderAgent?.(tab.contentId, active && pane.activeTabId === tab.id && (pane.host === 'float' ? floatingVisible : visible)):tab.kind==='start'? <div className={workbenchCss.guide}>
        <span className={workbenchCss.hero}><CompassGlyph size={56}/></span>
        {renderSideQuestion && <button type="button" className={workbenchCss.entry} onClick={() => openSideQuestion(pane.id)}><span className={workbenchCss.entryIcon}><IconQuestionOutline14 size={26}/></span><span className={workbenchCss.entryText}><span className={workbenchCss.entryTitle}>{tx('agent:btw.title')}</span></span></button>}
        <button type="button" className={workbenchCss.entry} disabled={!available} aria-keyshortcuts={isMac ? 'Alt+Meta+P' : 'Alt+Control+P'} onClick={() => open(pane.id, { kind: 'files' })}><span className={workbenchCss.entryIcon}><GuideArtworkFiles size={26}/></span><span className={workbenchCss.entryText}><span className={workbenchCss.entryTitle}>{tx('artifacts:workbench.files')}</span><span className={workbenchCss.entryDescription}>{tx('artifacts:workbench.files-description')}</span></span><ShortcutKeys keys={isMac ? ['⌥', '⌘', 'P'] : ['Alt', 'Ctrl', 'P']}/></button>
        <div className={`${workbenchCss.entry} ${workbenchCss.terminalEntry}`}><button type="button" className={workbenchCss.launch} aria-label={tx('artifacts:workbench.new-terminal')} aria-keyshortcuts="Control+`" disabled={!available || busy || !shell} onClick={() => void create(pane.id)}/><span className={workbenchCss.entryIcon}><PluginArtworkTerminal size={26}/></span><span className={workbenchCss.entryText}><span className={workbenchCss.titleRow}><span className={workbenchCss.entryTitle}>{tx('artifacts:workbench.new-terminal')}</span><Menu open={menu === pane.id} autoFocus align="end" items={shells.map(s => ({ id: s, label: s.split('/').at(-1)! }))} selectedId={shell} onClose={() => setMenu(undefined)} onSelect={s => { setShell(s); setMenu(undefined); void create(pane.id, s); }} anchor={<button type="button" className={workbenchCss.shellTrigger} disabled={busy || !shells.length} aria-label={tx('artifacts:workbench.shell')} aria-haspopup="menu" aria-expanded={menu === pane.id} onClick={() => setMenu(menu === pane.id ? undefined : pane.id)}><IconChevronDownOutline14/></button>}/></span><span className={workbenchCss.entryDescription}>{tx('artifacts:workbench.terminal-description')}</span></span><ShortcutKeys keys={[isMac ? '⌃' : 'Ctrl', '`']}/></div>
      </div> :tab.kind==='files'?<WorkspaceFiles call={call} view={navigatorFor(pane.id).view} onOpen={path=>open(pane.id,{kind:'file',path})}/>:tab.kind==='file'?mountedFileIds.has(tab.id) ? <WorkbenchFileNavigator visible={visibleFileIds.has(tab.id)} navigator={navigatorFor(pane.id)} onNavigate={path=>open(pane.id,{kind:'file',path},true)} key={`${tab.id}:${viewFor(tab.id).focusRevision ?? 0}`} onOpen={path=>open(pane.id,{kind:'file',path})} path={tab.title} call={call} view={viewFor(tab.id)}/> : <p role="status">{tx('artifacts:document.capacity')}</p> :<Suspense fallback={<p>{tx('artifacts:workbench.loading')}</p>}><TerminalView id={tab.contentId} call={call}/></Suspense>}
    </div>;
  };
  const usesWorkspaceTools = Object.values(state.tabs).some(tab => !['btw','subagent','changes','schedule'].includes(tab.kind) && findTabPane(state, tab.id).activeTabId === tab.id);
  return <div ref={root} className={`${workbenchCss.root} ${sidebarRightFlashCss.root}`} hidden={!active || !visible && !floatingVisible} inert={!active} data-workbench>
    {visible&&error&&<p role="alert" className={workbenchCss.notice}>{error}</p>}
    {visible&&!available&&usesWorkspaceTools&&<p className={workbenchCss.notice}>{tx('artifacts:workbench.unavailable')}</p>}
    <DockLayout state={state} active={active && (visible || floatingVisible)} canSplit={dockPaneIds(state).length<2} dropZones="horizontal" minPaneFraction={0.2} intents={intents}
      canAddTab={id=>!getPane(state,id).tabs.some(t=>state.tabs[t].kind==='start')}
      canCloseTab={id=>canCloseTab(state,id)} onRoom={fits=>{room.current=fits;}}
      labels={{emptyPane:tx('artifacts:workbench.empty-pane'),splitPane:tx('artifacts:workbench.split'),splitPaneDisabled:tx('artifacts:workbench.split-limit'),splitPaneNarrow:tx('artifacts:workbench.split-room'),splitPaneShortcut:isMac?'Meta+\\':'Control+\\',splitPaneKeys:isMac?['⌘','\\']:['Ctrl','+','\\'],closeTab:tx('artifacts:workbench.close-tab'),closeTabShortcut:isMac?'Alt+Meta+W':'Alt+Control+W',closeTabKeys:isMac?['⌥','⌘','W']:['Ctrl','+','Alt','+','W'],addTab:tx('artifacts:workbench.add-tab'),dockFloat:tx('artifacts:workbench.dock'),closeFloat:tx('artifacts:workbench.close-tab'),dropZone:{center:tx('artifacts:workbench.drop-center'),left:tx('artifacts:workbench.drop-left'),right:tx('artifacts:workbench.drop-right'),top:tx('artifacts:workbench.drop-top'),bottom:tx('artifacts:workbench.drop-bottom')}}}
      keepMounted={tab=>tab.kind==='subagent'||tab.kind==='schedule'||mountedFileIds.has(tab.id)} renderTab={body} renderTabMenuItems={renderTabMenuItems} renderTabTitle={tab=><span className={workbenchCss.tabTitle}>{tab.kind==='btw'?<IconQuestionOutline14/>:tab.kind==='schedule'?<IconClockOutline16/>:tab.kind==='subagent'?<IconAgentPresetOutline16/>:tab.kind==='start'?<CompassGlyph size={16}/>:tab.kind==='terminal'?<TerminalIcon/>:tab.kind==='files'?<FileTypeIcon kind="folder" size={16}/>:tab.kind==='changes'?null:<FileTypeIcon path={tab.title} size={16}/>}<span>{tab.kind==='schedule' && renderTaskTitle ? renderTaskTitle(tab.contentId,title(tab)??'') : title(tab)}</span></span>}
      chrome={<>
        {renderSideQuestion && <Tooltip label={tx('agent:btw.title')} side="bottom"><button type="button" className="inline-flex flex-none items-center justify-center w-[28px] h-[28px] p-[6px] text-muted-foreground leading-none bg-transparent border-none rounded-sm cursor-pointer [&_svg]:w-[15px] [&_svg]:h-[15px] hover:bg-accent" aria-label={tx('agent:btw.title')} onClick={() => openSideQuestion()}><IconQuestionOutline14/></button></Tooltip>}
        <Tooltip label={tx(fullscreen?'artifacts:workbench.restore':'artifacts:workbench.fullscreen')} shortcutKeys={isMac?['⌥','⌘','↩']:['Ctrl','+','Alt','+','Enter']} side="bottom" delayMs={500}>
          <button type="button" className="inline-flex flex-none items-center justify-center w-[28px] h-[28px] p-[6px] text-muted-foreground leading-none bg-transparent border-none rounded-sm cursor-pointer [&_svg]:w-[15px] [&_svg]:h-[15px] hover:bg-accent" aria-label={tx(fullscreen?'artifacts:workbench.restore':'artifacts:workbench.fullscreen')} aria-keyshortcuts={isMac?'Alt+Meta+Enter':'Alt+Control+Enter'} data-sidebar-right-mode={fullscreen?'push':'fullscreen'} onClick={toggleFullscreen}>{fullscreen?<ExitFullscreenGlyph/>:<FullscreenGlyph/>}</button>
        </Tooltip>
        <Tooltip label={tx('artifacts:workbench.collapse')} side="bottom" delayMs={500}>
          <button type="button" className="inline-flex flex-none items-center justify-center w-[28px] h-[28px] p-[6px] text-muted-foreground leading-none bg-transparent border-none rounded-sm cursor-pointer [&_svg]:w-[15px] [&_svg]:h-[15px] hover:bg-accent" aria-label={tx('artifacts:workbench.collapse-label')} data-sidebar-right-toggle onClick={()=>closePanel()}><IconPanelLeftOutline16 className="-scale-x-100"/></button>
        </Tooltip>
      </>}/>
  </div>;
}
function ShortcutKeys({ keys }: { keys: string[] }) { return <span className={workbenchCss.shortcut}>{keys.map(key => <kbd key={key}>{key}</kbd>)}</span>; }

function soleDockedTab(state: LayoutState, id: TabId): boolean {
  const pane=findTabPane(state,id);
  return pane.host==='dock' && pane.tabs.length===1 && dockPaneIds(state).length===1;
}
function canCloseTab(state: LayoutState, id: TabId): boolean {
  const tab=state.tabs[id];
  return !!tab && !(tab.kind==='start' && soleDockedTab(state,id));
}
