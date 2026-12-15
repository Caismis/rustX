import {traceAttemptKey,traceStepKey} from '../../../../protocol/app-server/trace-identity';
import { useTraceContexts } from './useTraceContexts';
import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted from pinned Harness ui-trajectory/TrajectoryTable.tsx and TrajectoryToolbar.tsx; see PROVENANCE.md. */
import { useCallback, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react';
import { isComposedTraceId, originalTraceId, traceInspectionHead, type TraceCache } from '../../client/trace';
import { IconSearchOutline16 } from '../../presentation/primitives/icons';
import { WorkflowNodeReadInspector, TrajectoryInspector, inspectorTabs } from './TrajectoryInspector';
import { TrajectoryLedger, type LedgerHandle } from './TrajectoryLedger';
import type { TrajectoryRowActions } from './TrajectoryRow';
import { TrajectoryTimeline } from './TrajectoryTimeline';
import { projectTrajectory, trajectoryItems, matchingCalls, matchedRecordIds, visibleItems, displayUniverse, preferredItem, selectionOf, ledgerRows, withHistoryGaps, completeHistoryThrough, rowOwnsKey, isInspectable, isBetweenTurnsItem, type InspectableDisplayItem, type StructuralDisplayItem, type TrajectoryFacet, type TrajectorySelection } from './layout';
import { searchItems } from './search';
import { searchRecords, useTraceSearch, type TraceSearch } from './useTraceSearch';
import type { InFlightAssistantMessage } from '../../../../protocol/app-server/v92';
import { type TraceLiveReader, withPartialAssistant, useTraceLive } from './useTraceLive';
import { timelineFocus, timelineProjectionRevision, trajectoryTimeline, type TrajectoryTimeRange } from './timeline';
import { useTrajectoryDurationMode } from './preferences';
import { trajectoryCss } from './trajectoryCss';
import { workflowCalls, withWorkflowNodes } from './workflow';
import { useWorkflowNodes } from './useWorkflowNodes';
import { useWorkflowRunCanvas } from '../workflows/run-canvas/context';
import { Input as TextInput } from '@/presentation/primitives/Input';
import { TraceErrorNotice } from './TraceErrorNotice';

const DETAILS_MIN_WIDTH = 320;
const DETAILS_MAX_WIDTH = 720;
const TABLE_MIN_WIDTH = 280;
const DETAILS_RESIZE_STEP = 16;
const TOOL_REQUEST_SHARE = 0.58;
const TOOL_REQUEST_MIN_WIDTH = 180;
const TOOL_REQUEST_MAX_WIDTH = 480;
const DEFAULT_TOOL_REQUEST_SHARE = 0.36;
const DEFAULT_TOOL_REQUEST_OFFSET = 56;

function clampDetailsWidth(width: number, splitWidth: number): number {
  const maxWidth = Math.max(DETAILS_MIN_WIDTH, Math.min(DETAILS_MAX_WIDTH, splitWidth - TABLE_MIN_WIDTH));
  return Math.round(Math.min(Math.max(width, DETAILS_MIN_WIDTH), maxWidth));
}

const skipRecordDetail = () => {};

function defaultToolRequestWidth(splitWidth: number): number {
  return Math.min(Math.max(splitWidth * DEFAULT_TOOL_REQUEST_SHARE - DEFAULT_TOOL_REQUEST_OFFSET, TOOL_REQUEST_MIN_WIDTH), TOOL_REQUEST_MAX_WIDTH);
}

export interface TrajectoryProps {
  cache: TraceCache;
  messageHistory?: TrajectoryRowActions['messageHistory'];
  searchTrace?: TraceSearch;
  flight?: InFlightAssistantMessage;
  readLive?: TraceLiveReader;
  offline?: boolean;
  conversationId?: string;
  onLatest?: () => void;
  loadEarlier: (gapBefore?: string) => void;
  onSelect: (id?: string) => void;
  onLoadDetail: (id: string) => void;
  onRetryDetail?: (id: string) => void;
}

/** Native owner selection stays in the read cache; display/facet lives locally. */
export function Trajectory({ cache, messageHistory, loadEarlier, searchTrace, flight, readLive, offline, conversationId, onSelect, onLoadDetail, onRetryDetail, onLatest }: TrajectoryProps) {
  const tx = useTranslation();
  const [query, setQuery] = useState('');
  const [mode, setMode] = useTrajectoryDurationMode();
  const [collapsedTurns, setCollapsedTurns] = useState<ReadonlySet<string>>(new Set());
  const [calls, setCalls] = useState<ReadonlySet<string>>(new Set());
  const [workflowExpansion, setWorkflowExpansion] = useState<{ epoch: number; ids: ReadonlySet<string> }>({ epoch: cache.epoch, ids: new Set() });
  const openedWorkflows = useMemo(() => workflowExpansion.epoch === cache.epoch ? workflowExpansion.ids : new Set<string>(), [workflowExpansion, cache.epoch]);
  const [selection, setSelection] = useState<TrajectorySelection | undefined>(() => {
    const initialRecords = [...(cache.lineageRecords ?? []), ...cache.page.records];
    const item = cache.selection ? preferredItem(trajectoryItems(tx, projectTrajectory(tx, initialRecords)), cache.selection.id) : undefined;
    return item ? selectionOf(item) : undefined;
  });
  const [focus, setFocus] = useState<{ epoch: number; ids: ReadonlySet<string>; range: TrajectoryTimeRange; revision: string } | null>(null);
  const [detailsWidth, setDetailsWidth] = useState<number | null>(null);
  const [toolRequestOffset, setToolRequestOffset] = useState<number | null>(null);
  const resize = useRef<{ pointerId: number; startX: number; startWidth: number; splitWidth: number; startOffset: number } | null>(null);
  // As in Harness, a newly selected record reopens the most recently used tab it has.
  const tabHistory = useRef<TrajectoryFacet[]>(['overview']);
  const ledger = useRef<LedgerHandle>(null);
  const focusedDisplay = useRef<string | undefined>(undefined);
  const [pendingFocus, setPendingFocus] = useState<string | undefined>(() => selection?.display_key);
  const context = useTraceContexts(cache, selection?.facet === 'request-input' ? undefined : selection?.owner_record_id);
  const text = query.trim();
  const remoteQuery = /\b(?:turn|step)\s+\d+\b/i.test(text) ? '' : text;
  const { result: search, earlier: searchEarlier } = useTraceSearch(searchTrace, remoteQuery, cache.epoch);
  const records = useMemo(() => {
    const loaded = [...(context.lineageRecords ?? []), ...context.records];
    const matches = search?.records.length ? searchRecords(loaded, search.records) : loaded;
    return withPartialAssistant(matches, flight);
  }, [context.lineageRecords, context.records, search?.records, flight]);
  const historyCursor = search ? search.before : cache.lineageCursor === undefined ? cache.page.next_cursor : cache.page.next_cursor ?? cache.lineageCursor;
  const loadingEarlier = search?.loading ?? cache.loading === true;
  const projection = useMemo(() => projectTrajectory(tx, records), [tx, records]);
  const allItems = useMemo(() => trajectoryItems(tx, projection, historyCursor), [tx, projection, historyCursor]);
  const matches = useMemo(() => {
    const local = searchItems(projection, query);
    if (!local || !search?.records.length) return local;
    const ids = new Set(search.records.map(record => record.id));
    return new Set([...local, ...allItems.filter(item => isInspectable(item) && ids.has(item.owner_record_id)
      && (item.type !== 'ContextRow' || item.record.kind === 'context')).map(item => item.display_key)]);
  }, [projection, query, search?.records, allItems]);
  const visible = useMemo(() => visibleItems(tx, allItems, records, calls, matches), [tx, allItems, records, calls, matches]);
  const workflowMap = useMemo(() => workflowCalls(records), [records]);
  const workflowRoots = useMemo(() => [...new Map([...workflowMap.values()].map(root => [root.id, root])).values()], [workflowMap]);
  const { nodes: workflowNodes, retry: retryWorkflowNodes } = useWorkflowNodes(cache, workflowRoots, openedWorkflows);
  const rows = useMemo(() => withHistoryGaps(withWorkflowNodes(ledgerRows(tx, projection, visible, collapsedTurns, matches !== null), workflowMap, openedWorkflows, workflowNodes), records, cache.gaps), [tx, projection, visible, collapsedTurns, matches, workflowMap, openedWorkflows, workflowNodes, records, cache.gaps]);
  const selectionItems = useMemo(() => displayUniverse(allItems, [...visible, ...rows.flatMap(row => row.item ? [row.item] : [])]), [allItems, visible, rows]);
  const matchingOwners = useMemo(() => matchedRecordIds(allItems, matches), [allItems, matches]);
  const selectedItem = selection ? preferredItem(selectionItems, selection.owner_record_id, selection) : undefined;
  const selected = selectedItem?.record ?? (cache.selection?.id === selection?.owner_record_id ? cache.selection : undefined);
  const selectedDetail = selection ? cache.details[selection.owner_record_id] : undefined;
  const partial = selected?.id.startsWith('partial:') ? flight : undefined;
  const requestId = flight?.request_id ?? (selected?.kind === 'request' && selected.state === 'running' ? selected.request?.request_id : undefined);
  const live = useTraceLive(readLive, requestId ?? null, selected && !isComposedTraceId(selected.id) ? selected.tool?.occurrence ?? null : null);
  const firstOutput = live?.first_output_ms;
  const timelineModel = useMemo(() => trajectoryTimeline(tx, projection, mode, { requestId, firstOutput }), [tx, projection, mode, requestId, firstOutput]);
  const executions = useMemo(() => matchingCalls(records), [records]);
  // Loaded-window ordinals, like the Turn labels: identity stays native.
  const requestNumbers = useMemo(() => new Map(records.filter(record => record.kind === 'request').map((record, index) => [record.id, index + 1])), [records]);
  const foldableTurns = useMemo(() => new Set(projection.sections.flatMap(section => section.kind === 'turn'
    && allItems.filter(item => isInspectable(item) && !isBetweenTurnsItem(item) && item.type !== 'SystemPromptCell' && item.type !== 'RequestBoundary' && traceAttemptKey(item.record.location) === section.ownerKey).length > 1
    ? [section.ownerKey] : [])), [projection, allItems]);
  // Timeline focus is valid only within the Trace read domain that created it.
  // Within one epoch (prepend, lifecycle refresh) it persists as native record
  // identities, so renumbered Turns and moved coordinates keep its ownership.
  // A rebase onto a new epoch retires it: no stale set can dim the new domain.
  const focusedIds = focus?.epoch === cache.epoch ? focus.ids : null;
  const revision = timelineProjectionRevision(timelineModel, mode);
  const range = useMemo<TrajectoryTimeRange | null>(() => {
    if (focus?.epoch === cache.epoch && focus.revision === revision) return focus.range;
    const spans = timelineModel?.spans.filter(span => focusedIds?.has(span.ownerId ?? span.id)) ?? [];
    return spans.length ? { start: Math.min(...spans.map(span => span.start)), end: Math.max(...spans.map(span => span.end)) } : null;
  }, [timelineModel, focusedIds, focus, cache.epoch, revision]);
  const setRange = (range: TrajectoryTimeRange | null) => {
    const ids = timelineFocus(timelineModel, range);
    setFocus(ids && range ? { epoch: cache.epoch, ids, range, revision } : null);
  };
  const inputTrigger = useRef<HTMLButtonElement | undefined>(undefined);
  const select = useCallback((item?: InspectableDisplayItem, facet?: TrajectoryFacet, trigger?: HTMLButtonElement) => {
    inputTrigger.current = trigger;
    if (item) {
      const tabs = inspectorTabs(item);
      const recent = facet ?? [...tabHistory.current].reverse().find(tab => tab !== 'request-input' && tabs.includes(tab));
      setSelection({ ...selectionOf(item), facet: recent ?? (tabs.includes(item.facet) ? item.facet : tabs[0]!) });
      if (!trigger) setPendingFocus(item.display_key);
    } else setSelection(undefined);
    onSelect(item?.owner_record_id.startsWith('partial:') ? undefined : item?.owner_record_id);
  }, [onSelect]);
  const setFacet = (facet: TrajectoryFacet) => {
    tabHistory.current = [...tabHistory.current.filter(tab => tab !== facet), facet];
    setSelection(current => current ? { ...current, facet } : current);
  };

  // A native tool landing can arrive while a resident child Trace is hidden.
  const landingEpoch = useRef<number | undefined>(undefined);
  useLayoutEffect(() => {
    if (!cache.located || !cache.selection || landingEpoch.current === cache.epoch) return;
    landingEpoch.current = cache.epoch;
    const item = preferredItem(allItems, cache.selection.id);
    setQuery(''); setCollapsedTurns(new Set()); setCalls(new Set()); setFocus(null);
    if (item) { setSelection(selectionOf(item)); setPendingFocus(item.display_key); }
  }, [cache.epoch, cache.located, cache.selection, allItems]);

  // Selection migration only follows semantic regrouping, never a detail reply.
  useLayoutEffect(() => {
    if (selection && selectedItem) {
      const active = document.activeElement as HTMLElement | null;
      const moved = selection.display_key !== selectedItem.display_key;
      if (focusedDisplay.current === selection.display_key) {
        if (moved && (active === document.body || active?.dataset.displayKey === selection.display_key)) setPendingFocus(selectedItem.display_key);
        else if (active === document.body) ledger.current?.restoreFocus(selectedItem.display_key);
      }
      if (moved) setSelection({ ...selection, display_key: selectedItem.display_key });
    }
  }, [selection, selectedItem]);
  const activeKey = selection?.display_key;
  const canLoadEarlier = Boolean(historyCursor) && !loadingEarlier;
  const requestOlder = () => ledger.current?.loadEarlier();
  const toggleTurn = (id: string) => setCollapsedTurns(current => { const next = new Set(current); if (!next.delete(id)) next.add(id); return next; });
  const toggleCalls = (id: string) => setCalls(current => { const next = new Set(current); if (!next.delete(id)) next.add(id); return next; });
  const callOwners = useMemo(() => new Set([...executions].flatMap(([owner, tools]) => tools.length ? [owner] : [])), [executions]);
  const close = () => {
    if (inputTrigger.current?.isConnected) inputTrigger.current.focus({ preventScroll: true });
    else if (selection) setPendingFocus(rows.find(row => rowOwnsKey(row, selection.display_key))?.display_key);
    select();
  };
  // Reveal a record from the inspector or the overview: unfold its Turn and
  // its Assistant's calls, and drop a search or focus that would hide it.
  const open = (item: InspectableDisplayItem, facet?: TrajectoryFacet) => {
    const attempt = traceAttemptKey(item.record.location);
    if (attempt) setCollapsedTurns(current => { const next = new Set(current); next.delete(attempt); return next; });
    setCalls(current => new Set([...current].filter(owner => !executions.get(owner)?.some(record => record.id === item.owner_record_id))));
    if (matches && !matches.has(item.display_key)) setQuery('');
    if (focusedIds && !focusedIds.has(item.owner_record_id)) setRange(null);
    select(item, facet);
  };
  const openRecord = (id: string, facet?: TrajectoryFacet) => {
    const item = allItems.find((candidate): candidate is InspectableDisplayItem => isInspectable(candidate) && candidate.owner_record_id === id
      && (candidate.type === 'RequestBoundary' || candidate.type === 'RecordRow'));
    if (item) open(item, facet);
  };
  // Span Link targets: a proactive Compaction names the Turns that triggered or
  // waited on it, resolved through the loaded projection to their display labels.
  const turnLabelOf = (attemptId: string) => {
    const section = projection.sections.find(section => section.kind === 'turn' && section.nativeAttemptId === attemptId);
    return section?.kind === 'turn' ? tx('trajectory:copy.turn-value', { p0: section.displayOrdinal }) : undefined;
  };
  // Activating a Span Link selects the first record of that Turn, which unfolds
  // and scrolls to it through the ordinary selection path.
  const focusTurn = (attemptId: string) => {
    const section = projection.sections.find(section => section.kind === 'turn' && section.nativeAttemptId === attemptId);
    const ownerKey = section?.kind === 'turn' ? section.ownerKey : undefined;
    const target = ownerKey === undefined ? undefined : allItems.find((candidate): candidate is InspectableDisplayItem => isInspectable(candidate)
      && candidate.type !== 'ContextRow' && candidate.type !== 'SystemPromptCell' && candidate.type !== 'RequestBoundary'
      && traceAttemptKey(candidate.record.location) === ownerKey);
    if (target) open(target);
  };
  const runCanvas = useWorkflowRunCanvas();
  const completeWorkflowNodes = useCallback((loaded: import('./workflow').WorkflowNodes | undefined, rootId: string) => {
    const cacheCut = cache.readCuts?.[rootId];
    return loaded
      && !loaded.loading
      && !loaded.error
      && (!cacheCut || JSON.stringify(loaded.cut) === JSON.stringify(cacheCut))
      ? loaded
      : undefined;
  }, [cache.readCuts]);
  const openNodeCanvas = useCallback((node: import('./workflow').WorkflowTraceNode, source: import('./workflow').WorkflowNodes, trigger: HTMLElement | null) => {
    const cacheCut = cache.readCuts?.[source.root.id];
    const completeSource = completeWorkflowNodes(source, source.root.id);
    const traceRoot = completeSource?.root ?? records.find(record => record.id === source.root.id) ?? source.root;
    runCanvas?.openRunCanvas({
      runId: node.instance.block.run,
      workflowId: node.instance.block.definition.workflow_id,
      conversationId: node.instance.block.run.conversation_id,
      selectedVisit: node.instance,
      // Omit the prior-cut header when adopting a newer cut so exact lookup fetches fresh state/refs.
      selectedTraceNode: completeSource ? node : undefined,
      traceRoot,
      traceNodes: completeSource?.nodes,
      traceReader: completeSource?.reader ?? cache.fields ?? source.reader,
      traceCut: completeSource?.cut ?? cacheCut ?? source.cut,
      sourceMode: 'history',
    }, trigger);
  }, [runCanvas, records, cache.readCuts, cache.fields, completeWorkflowNodes]);
  const openRootCanvas = useCallback((root: import('../../../../protocol/app-server/v92').TraceRecord, trigger: HTMLElement | null) => {
    const loaded = workflowNodes.get(root.id);
    const cacheCut = cache.readCuts?.[root.id];
    const completeLoaded = completeWorkflowNodes(loaded, root.id);
    const cut = completeLoaded?.cut ?? cacheCut ?? loaded?.cut;
    const detailPage = cache.details[root.id]?.page;
    const detailHead = cut && detailPage && JSON.stringify(detailPage.read_cut) === JSON.stringify(cut)
      ? traceInspectionHead(detailPage, originalTraceId(root.id))
      : undefined;
    const workflow = detailHead?.content.type === 'workflow' ? detailHead.content : undefined;
    runCanvas?.openRunCanvas({
      ...(workflow ? { runId: workflow.run_id, workflowId: workflow.workflow_id } : {}),
      conversationId: workflow?.run_id.conversation_id ?? cut?.conversation_id ?? '',
      traceRoot: root,
      traceNodes: completeLoaded?.nodes,
      traceReader: completeLoaded?.reader ?? cache.fields,
      traceCut: cut,
      sourceMode: 'history',
    }, trigger);
  }, [runCanvas, workflowNodes, cache.details, cache.fields, cache.readCuts, completeWorkflowNodes]);
  const actions: TrajectoryRowActions = { select, selectedInput: selection?.facet === 'request-input' ? selection.owner_record_id : undefined, toggleTurn, toggleCalls, foldableTurns, callOwners, requestNumbers, messageHistory, workflows: workflowMap, openedWorkflows,
    turnLabel: turnLabelOf,
    openWorkflowNodeCanvas: runCanvas ? openNodeCanvas : undefined,
    openWorkflowRootCanvas: runCanvas ? openRootCanvas : undefined,
    toggleWorkflow: id => {
      if (openedWorkflows.has(id) && selection?.workflow_node && selection.owner_record_id === id) select();
      setWorkflowExpansion(current => { const ids = new Set(current.epoch === cache.epoch ? current.ids : []); if (!ids.delete(id)) ids.add(id); return { epoch: cache.epoch, ids }; });
    } };
  // Harness locates a detail by its section and group: "Turn 2 · Step 1".
  const location = (() => {
    const attempt = selected&&traceAttemptKey(selected.location);
    if (!attempt) return undefined;
    const step = traceStepKey(selected.location);
    const turn = allItems.find((item): item is StructuralDisplayItem => item.type === 'TurnHeader' && item.ownerKey === attempt);
    const group = allItems.find((item): item is StructuralDisplayItem => item.type === 'GroupHeader' && item.ownerKey === attempt && item.stepKey === step);
    return { turn: turn?.label, group: group?.label };
  })();
  const unresolvedWorkflow = selection?.workflow_node && !selectedItem && openedWorkflows.has(selection.owner_record_id)
    && workflowRoots.some(root => root.id === selection.owner_record_id)
    && (!workflowNodes.has(selection.owner_record_id) || workflowNodes.get(selection.owner_record_id)?.loading || workflowNodes.get(selection.owner_record_id)?.error)
    ? selection.workflow_node : undefined;
  const selectedWorkflowRoot = selectedItem && selectedItem.type !== 'WorkflowNode' ? workflowMap.get(selectedItem.owner_record_id) : undefined;
  const inspectorOpenCanvas = runCanvas && selectedItem
    ? (selectedItem.type === 'WorkflowNode'
      ? (trigger: HTMLElement | null) => openNodeCanvas(selectedItem.workflowNode, selectedItem.workflowSource, trigger)
      : selectedWorkflowRoot
        ? (trigger: HTMLElement | null) => openRootCanvas(selectedWorkflowRoot, trigger)
        : undefined)
    : undefined;
  const inputCut = selected && !isComposedTraceId(selected.id) ? cache.readCuts?.[selected.id] : undefined;
  const directInput = selection?.facet === 'request-input' && inputCut && cache.fields;
  const inspector = selected && selection && selectedItem
    ? <TrajectoryInspector key={selection.display_key} item={selectedItem} partial={partial} firstOutput={selected?.request?.request_id === requestId || partial ? firstOutput : undefined} liveToolResult={live?.tool_result} detail={selectedDetail?.detail} onLoadEarlier={loadEarlier} detailPage={selectedDetail?.page} detailReader={selectedDetail?.reader} loading={selectedDetail?.loading} stale={selectedDetail?.stale} error={directInput ? undefined : selectedDetail?.error} errorKind={directInput ? undefined : selectedDetail?.errorKind} offline={offline} contentCache={cache.contentCache} conversationId={conversationId} activationId={cache.readCuts?.[selected.id]?.activation_id ?? cache.page.read_cut?.activation_id ?? null}
      inputCut={inputCut} inputReader={cache.fields}
      facet={selection.facet} onFacet={setFacet} onLoadDetail={directInput ? skipRecordDetail : onLoadDetail} onRetryDetail={onRetryDetail ?? onLoadDetail} onClose={close} location={location}
      records={records} executions={executions} requestNumbers={requestNumbers} completeHistory={completeHistoryThrough(records, selected.id, historyCursor, cache.gaps)} onOpen={openRecord}
      turnLabel={turnLabelOf} onFocusTurn={focusTurn} onOpenWorkflowCanvas={inspectorOpenCanvas} messageHistory={messageHistory} />
    : unresolvedWorkflow ? <WorkflowNodeReadInspector node={unresolvedWorkflow.instance} error={workflowNodes.get(selection!.owner_record_id)?.error} errorKind={workflowNodes.get(selection!.owner_record_id)?.errorKind}
      onRetry={() => retryWorkflowNodes(selection!.owner_record_id)} onClose={close} /> : null;
  const splitStyle = toolRequestOffset === null ? undefined : { '--trajectory-tool-request-width': `calc(58cqw - ${toolRequestOffset}px)` } as CSSProperties;
  const turnIds = projection.sections.flatMap(section => section.kind === 'turn' ? [section.ownerKey] : []);
  const allTurnsCollapsed = foldableTurns.size > 0 && [...foldableTurns].every(id => collapsedTurns.has(id));
  const allCallsCollapsed = callOwners.size > 0 && [...callOwners].every(id => calls.has(id));
  const workflowRootIds = useMemo(() => workflowRoots.map(root => root.id), [workflowRoots]);
  const allSubCallsCollapsed = workflowRootIds.length === 0 || !workflowRootIds.some(id => openedWorkflows.has(id));
  return <section className={trajectoryCss.root} data-conversation-composer-overlay="" aria-label={tx('trajectory:view.trajectory')} onFocusCapture={event => {
    focusedDisplay.current = (event.target as HTMLElement).closest<HTMLElement>('[data-display-key]')?.dataset.displayKey;
  }}>
    <div className={trajectoryCss.toolbar} role="toolbar" aria-label={tx('trajectory:toolbar.aria')}>
      <div className={trajectoryCss.toolbarActions}>
        {cache.located && onLatest && <button type="button" className={trajectoryCss.action} onClick={() => { select(); ledger.current?.followTail(); onLatest(); }}>{tx('agent:agent-transcript.return-to-latest')}</button>}
        <button type="button" className={trajectoryCss.toggle} aria-label={tx('trajectory:toolbar.use-actual-duration')} aria-pressed={mode === 'duration'}
          title={mode === 'duration' ? tx('trajectory:toolbar.use-equal-width') : tx('trajectory:toolbar.use-actual-duration')}
          onClick={() => { setMode(mode === 'duration' ? 'sequence' : 'duration'); setRange(null); }}>
          <svg className={trajectoryCss.toggleIcon} viewBox="0 0 16 16" fill="none" aria-hidden="true"><circle cx="8" cy="8" r="5.25" /><path d="M8 4.75V8l2.25 1.5" /></svg>
          {tx('trajectory:toolbar.duration')}
        </button>
        <button type="button" className={trajectoryCss.action} aria-label={allTurnsCollapsed ? tx('trajectory:toolbar.expand-turns') : tx('trajectory:toolbar.collapse-turns')} aria-pressed={allTurnsCollapsed}
          title={allTurnsCollapsed ? tx('trajectory:toolbar.expand-turns') : tx('trajectory:toolbar.collapse-turns')}
          onClick={() => setCollapsedTurns(allTurnsCollapsed ? new Set() : new Set(turnIds))}>
          <span className={trajectoryCss.actionIcon} aria-hidden="true">{allTurnsCollapsed ? '⊞' : '⊟'}</span>{tx('trajectory:toolbar.turns')}
        </button>
        <button type="button" className={trajectoryCss.action} aria-label={allCallsCollapsed ? tx('trajectory:toolbar.expand-calls') : tx('trajectory:toolbar.collapse-calls')} aria-pressed={allCallsCollapsed}
          title={allCallsCollapsed ? tx('trajectory:toolbar.expand-calls') : tx('trajectory:toolbar.collapse-calls')}
          onClick={() => setCalls(allCallsCollapsed ? new Set() : new Set(callOwners))}>
          <span className={trajectoryCss.actionIcon} aria-hidden="true">{allCallsCollapsed ? '⊞' : '⊟'}</span>{tx('trajectory:toolbar.calls')}
        </button>
        <button type="button" className={trajectoryCss.action} aria-label={allSubCallsCollapsed ? tx('trajectory:toolbar.expand-sub-calls') : tx('trajectory:toolbar.collapse-sub-calls')} aria-pressed={allSubCallsCollapsed}
          title={allSubCallsCollapsed ? tx('trajectory:toolbar.expand-sub-calls') : tx('trajectory:toolbar.collapse-sub-calls')}
          onClick={() => {
            if (!allSubCallsCollapsed && selection?.workflow_node) select();
            setWorkflowExpansion({ epoch: cache.epoch, ids: allSubCallsCollapsed ? new Set(workflowRootIds) : new Set() });
          }}>
          <span className={trajectoryCss.actionIcon} aria-hidden="true">{allSubCallsCollapsed ? '⊞' : '⊟'}</span>{tx('trajectory:toolbar.sub-calls')}
        </button>
      </div>
      <div className={trajectoryCss.search}>
        <IconSearchOutline16 size={11} className={trajectoryCss.searchIcon} />
        <TextInput unstyled type="search" maxLength={256} spellCheck={false} className={trajectoryCss.searchInput} aria-label={tx('trajectory:toolbar.search')} value={query} onChange={event => setQuery(event.target.value)} placeholder={tx('trajectory:toolbar.search-placeholder')} />
      </div>
    </div>
    {offline && <p role="status" className={trajectoryCss.noteCls}>{tx(records.length ? 'trajectory:state.offline-retained' : 'trajectory:state.offline')}</p>}
    {search?.error && <TraceErrorNotice error={search.error} errorKind={search.errorKind} className={trajectoryCss.error} compact />}
    {!search?.error && cache.error && <TraceErrorNotice error={cache.error} errorKind={cache.errorKind} className={trajectoryCss.error} compact />}
    {!search?.error && !cache.error && cache.lineageError && <TraceErrorNotice error={cache.lineageError} errorKind={cache.lineageErrorKind} className={trajectoryCss.error} compact />}
    {!search?.error && !cache.error && !cache.lineageError && context.error && <TraceErrorNotice error={context.error} errorKind={context.errorKind} onRetry={context.retry} className={trajectoryCss.error} compact />}
    {[...workflowNodes.values()].filter(value => value.error && !(unresolvedWorkflow && value.root.id === selection?.owner_record_id)).map(value => (
      <TraceErrorNotice key={value.root.id} error={value.error} errorKind={value.errorKind} onRetry={() => retryWorkflowNodes(value.root.id)} className={trajectoryCss.error} compact />
    ))}
    {/* Epoch retires read-domain ownership; the Timeline separately fences
        coordinate interactions by its semantic projection revision. */}
    <TrajectoryTimeline key={cache.epoch} model={timelineModel} mode={mode} range={range}
      selectedId={timelineModel?.spans.find(span => span.displayKey === selection?.display_key)?.id ?? null}
      searchMatches={matches === null ? null : new Set(timelineModel?.spans.filter(span => span.displayKey ? matches.has(span.displayKey) : matchingOwners?.has(span.ownerId ?? span.id)).map(span => span.id))}
      onRangeChange={setRange}
      hasEarlierRecords={Boolean(historyCursor)} canLoadEarlier={canLoadEarlier} loadingEarlier={loadingEarlier} onLoadEarlier={requestOlder}
      onSelect={id => {
        const span = timelineModel?.spans.find(span => span.id === id);
        const item = span?.displayKey ? allItems.find((item): item is InspectableDisplayItem => item.display_key === span.displayKey && isInspectable(item)) : preferredItem(allItems, id);
        if (item) open(item);
      }}
      onReveal={id => {
        const span = timelineModel?.spans.find(span => span.id === id);
        const key = span?.displayKey ?? preferredItem(allItems, id)?.display_key;
        if (key) ledger.current?.reveal(key);
      }} />
    <div className={trajectoryCss.split} style={splitStyle}>
      <div className={trajectoryCss.ledgerPane}>
        <TrajectoryLedger ref={ledger} rows={rows} first={records[0]?.id} activeKey={activeKey} focusKey={pendingFocus} onFocused={() => setPendingFocus(undefined)}
          folded={collapsedTurns} focusedIds={focusedIds} actions={actions} close={close}
          loadEarlier={search ? searchEarlier : loadEarlier} canLoadEarlier={canLoadEarlier} loading={loadingEarlier} searching={matches !== null} />
      </div>
      {inspector && <aside className={trajectoryCss.details} aria-label={tx('trajectory:details.event')} style={detailsWidth === null ? undefined : { width: detailsWidth }}>
        <div className={trajectoryCss.detailsResizeHandle} role="separator" aria-label={tx('trajectory:details.resize')} aria-orientation="vertical" tabIndex={0}
          title={tx('trajectory:details.resize-title')}
          onDoubleClick={() => { setDetailsWidth(null); setToolRequestOffset(null); }}
          onPointerDown={event => {
            if (event.button !== 0) return;
            const details = event.currentTarget.parentElement;
            const split = details?.parentElement;
            if (!details || !split) return;
            const splitWidth = split.getBoundingClientRect().width;
            resize.current = { pointerId: event.pointerId, startX: event.clientX, startWidth: details.getBoundingClientRect().width, splitWidth,
              startOffset: toolRequestOffset ?? splitWidth * TOOL_REQUEST_SHARE - defaultToolRequestWidth(splitWidth) };
            event.currentTarget.setPointerCapture(event.pointerId);
            event.preventDefault();
          }}
          onPointerMove={event => {
            const drag = resize.current;
            if (!drag || drag.pointerId !== event.pointerId) return;
            const width = clampDetailsWidth(drag.startWidth + drag.startX - event.clientX, drag.splitWidth);
            setDetailsWidth(width);
            setToolRequestOffset(drag.startOffset + (width - drag.startWidth) * TOOL_REQUEST_SHARE);
          }}
          onPointerUp={event => {
            if (resize.current?.pointerId !== event.pointerId) return;
            resize.current = null;
            event.currentTarget.releasePointerCapture(event.pointerId);
          }}
          onPointerCancel={() => { resize.current = null; }}
          onKeyDown={event => {
            if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
            const details = event.currentTarget.parentElement;
            const split = details?.parentElement;
            if (!details || !split) return;
            const current = details.getBoundingClientRect().width;
            const splitWidth = split.getBoundingClientRect().width;
            const width = clampDetailsWidth(current + (event.key === 'ArrowLeft' ? 1 : -1) * DETAILS_RESIZE_STEP, splitWidth);
            setDetailsWidth(width);
            setToolRequestOffset((toolRequestOffset ?? splitWidth * TOOL_REQUEST_SHARE - defaultToolRequestWidth(splitWidth)) + (width - current) * TOOL_REQUEST_SHARE);
            event.preventDefault();
          }} />
        {inspector}
      </aside>}
    </div>
  </section>;
}
