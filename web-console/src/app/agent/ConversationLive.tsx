import { useSearchLanding } from './MessageSearchNavigation';
import { useComposerContent, useFollowups } from './useComposerContent';
import { JournalSourceProvider } from './ObservationSource';
import { contentBindings } from '../../../../protocol/app-server/projection';
import { useSubagents } from './subagent-context';
import { ToolInspectionContext, useToolTraceNavigation } from './tool-inspection';
import type { AppServerClient } from '../../client/app-server';
import { isDurableColdRead } from '../../client/cold-reads';
import type { SessionView } from '../../client/contracts';
import { shallowEqual, useClientSelector } from '../../client/selectors';
import { AgentTranscript } from './AgentTranscript';
import { ContextSeat } from './ContextSeat';
import { CompactionCheckpoint } from './CompactionCheckpoint';
import { useCompactionHistory } from './useCompactionHistory';
import { Button } from '@/components/ui/button';
import { sameWorkflowView, useWorkflowContent } from './useWorkflowContent';
import { ConversationStats } from './UsageStats';
import { TodoDock } from '../composer/TodoDock';
import { GoalDock } from '../composer/GoalDock';
import { QueueDock } from '../composer/QueueDock';
import { activeAttempt, canActivateHistory, lineageSwitchSafe } from '../../bindings/projection';
import { deriveSessionProductState } from '../../bindings/session-product';
import { todoDock, goalDock } from '../../bindings/composer-context';
import { ChatViewport } from '../../presentation/layout/ChatViewport';
import { Trajectory } from '../trajectory/Trajectory';
import { TraceErrorNotice } from '../trajectory/TraceErrorNotice';
import { SessionPanel } from './SessionPanel';
import type { ResponseAction } from '../commands/native';
import type { CanonicalContentLocator, CompletedResponseView, SessionMessageVersion } from '../../../../protocol/app-server/v109';
import { sameTarget } from '../../../../protocol/app-server/attachment-identity';
import { useMessageVersions } from './message-version-reading';
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import { responseRetryReady, type ResponseRetry } from './response-retry';
import { UserMessage, AssistantMessage, MessageFile } from '../../presentation/agent/Message';
import { AttachmentCard } from '../../presentation/attachments/AttachmentCard';
import { useTranslation } from '../../locale/react';
import { TurnNavigator } from './TurnNavigator';
import { transcriptContent, transcriptPresentation, turnAnchor } from '../../client/transcript';
import { firstSubmissions } from '../new-conversation/first-submit';
import { ConversationRunCanvasHost } from '../workflows/run-canvas/ConversationRunCanvasHost';
import { ExpressEventContext } from '../../presentation/markdown/ExpressCard';

export function ConversationLive({ client, sessionId, mode, disabled, historicalPending, retry, forking, onHistorical, previewCurrent, onMode, versionDestination, messageVersionFocus, onRetryMessage, onSwitchMessageVersion }: {
  client: AppServerClient; sessionId?: string; mode: 'chat' | 'trajectory'; disabled: boolean; historicalPending?: boolean; forking?: CompletedResponseView;
  onMode?: (mode: 'chat' | 'trajectory') => void;
  retry?: ResponseRetry;
  onHistorical: (id: ResponseAction, response: CompletedResponseView) => void;
  previewCurrent?: () => boolean;
  versionDestination?: string;
  messageVersionFocus?: { conversationId: string; messageId?: string };
  onRetryMessage?: (locator: CanonicalContentLocator, replacementText?: string) => void;
  onSwitchMessageVersion?: (version: SessionMessageVersion) => void;
}) {
  const scope = useSubagents();
  const tx=useTranslation(), viewport=useRef<ChatViewport>(null), [active,setActive]=useState<string | null>();
  const submission = useSyncExternalStore(firstSubmissions(client).subscribe, () => sessionId ? firstSubmissions(client).session(sessionId) : undefined);
  const pause = useClientSelector(client, state => {
    if (!sessionId) return undefined;
    const product = deriveSessionProductState(tx, state, state.views[sessionId], sessionId);
    return product.status === 'waiting' || product.status === 'stopping' ? product.label : undefined;
  });
  const tracePreview = useClientSelector(client, state => {
    const view = sessionId ? state.views[sessionId] : undefined;
    return mode === 'trajectory' && isDurableColdRead(view) ? view?.tracePreview : undefined;
  });
  const readingOwner = useClientSelector(client, state => {
    const native = sessionId ? state.views[sessionId] : undefined;
    const coldReadable = isDurableColdRead(native);
    return { endpoint: state.endpoint, authority: state.authorityId, authorityRevision: state.authorityRevision, node: native?.nodeId, conversation: native?.target?.conversation_id ?? native?.nodeConversationId,
      connected: state.connection === 'connected',
      coldReadable,
      error: native?.error,
      loading: state.connection === 'connected' && !!native && !native.error && !native.deleting && (native.attachment === 'attaching' || native.attachment === 'resynchronizing' || native.observationState === 'checkpointLoading' || !!native.passiveHistory && !native.target && (mode === 'trajectory' ? !native.tracePreview : !native.preview)),
      wanted: !!native && native.attachmentIntent === 'wanted' && !native.deletionCommitted,
      checkpointPending: !!native && !native.snapshot && !native.passiveHistory && native.attachmentIntent === 'wanted' && !native.deletionCommitted };
  }, shallowEqual);
  const selectedView = useClientSelector(client, state => {
    const native = sessionId ? state.views[sessionId] : undefined;
    const retrying = !!retry && retry.view.id === sessionId && !responseRetryReady(retry, native);
    const view = retrying ? retry.view : native;
    if (!view) return undefined;
    const cold = isDurableColdRead(view);
    const passiveHistory = cold && !!view.passiveHistory;
    const preview = !view.snapshot && view.target?.conversation_id === view.preview?.conversationId
      ? view.preview : cold && (passiveHistory || view.preview?.conversationId !== view.snapshot?.conversation_id) ? view.preview : undefined;
    const observing = !!preview && preview.conversationId === view.nodeConversationId && state.connection === 'connected' && canActivateHistory(view);
    const snapshot = preview ? { messages: [], attempt: null, statuses: preview.statuses ?? [], conversation_id: preview.conversationId, transcript: preview.tail ?? preview.history.page } : view.snapshot;
    if (!snapshot) return undefined;
    return { retrying, revision: view.attachmentIntentRevision, hasBranches: !!view.summary?.has_branches, nodeId:view.nodeId,generation:state.generation,content: preview ? preview.tail ? transcriptContent(preview.history, preview.tail.content ?? []) : preview.history.page.content ?? [] : transcriptContent(view.history,contentBindings(view.snapshot!)), collections: view.checkpoint?.collections, hasCheckpoint: !!view.checkpoint, configurationObservation:state.configurationObservation?.[view.id], id: view.id, target: view.target, observation: view.attachmentObservation, readable: !disabled && client.isAttachmentObservationCurrent(view.id, view.attachmentObservation), inbound: 'inbound' in snapshot ? snapshot.inbound : undefined, messages: snapshot.messages, message_descriptors: 'message_descriptors' in snapshot ? snapshot.message_descriptors : [], attempt: snapshot.attempt, submissions: view.submissions, sendingSubmissions: view.sendingSubmissions,
      capabilities: 'capabilities' in snapshot ? snapshot.capabilities : undefined, transcript: snapshot.transcript, statuses: snapshot.statuses, pending_interactions: 'pending_interactions' in snapshot ? snapshot.pending_interactions : undefined, conversation_id: snapshot.conversation_id,
      observing, readingPreview: !!preview, history: preview?.history ?? view.history, trace: mode === 'trajectory' ? view.trace : undefined,
      safe: !retrying && (observing || lineageSwitchSafe(view)), disabled: retrying || disabled || !observing && !client.isAttachmentControlCurrent(view.id, view.attachmentObservation)
        || !!view.modelMutation || !!view.snapshot?.shutting_down || !!view.snapshot?.durability_failure };
  }, shallowEqual);
  const retainedReading = useRef<{ client: AppServerClient; sessionId?: string; endpoint?: string; authority?: string; authorityRevision?: number; replay?: SessionView; view: NonNullable<typeof selectedView> }>(undefined);
  if (retainedReading.current && (retainedReading.current.client !== client || retainedReading.current.sessionId !== sessionId
    || retainedReading.current.endpoint !== readingOwner.endpoint || retainedReading.current.authority !== readingOwner.authority || retainedReading.current.authorityRevision !== readingOwner.authorityRevision || retainedReading.current.replay !== retry?.view
    || retainedReading.current.view.nodeId !== readingOwner.node || retainedReading.current.view.conversation_id !== readingOwner.conversation)) retainedReading.current = undefined;
  const availableView = selectedView?.readingPreview && readingOwner.checkpointPending
    && (!retainedReading.current?.view.readingPreview || retainedReading.current.view.generation !== selectedView.generation)
    && retainedReading.current?.view.conversation_id === selectedView.conversation_id ? undefined : selectedView;
  if (availableView) retainedReading.current = { client, sessionId, endpoint: readingOwner.endpoint, authority: readingOwner.authority, authorityRevision: readingOwner.authorityRevision, replay: retry?.view, view: availableView };
  const retained = !availableView && readingOwner.checkpointPending ? retainedReading.current?.view : undefined;
  const view = availableView ?? (retained && { ...retained, target: undefined, observation: undefined, readable: false, disabled: true, safe: false, hasCheckpoint: false, configurationObservation: undefined });
  const readingPending = !!retained;
  const switchVersion = scope?.selected ? undefined : onSwitchMessageVersion;
  const messageControls = mode === 'chat' && !!onRetryMessage && !!switchVersion;
  const versions = useMessageVersions(client, switchVersion && view?.hasBranches && (view.observing || view.readable) && !view.retrying && !readingPending ? view : undefined);
  const searchHit = useSearchLanding(client, sessionId, viewport, view?.target,
    mode === 'chat' && !!view?.history && !view.retrying && !readingPending
      && (view.observing ? !view.history.loading : view.readable && !view.readingPreview));
  const visitedVersion = useRef<typeof messageVersionFocus>(undefined);
  useEffect(() => {
    const target = view?.target;
    const id = messageVersionFocus?.messageId;
    if (!sessionId || !id || !target || !view.readable || !view.history || !messageControls
      || messageVersionFocus?.conversationId !== target.conversation_id || visitedVersion.current === messageVersionFocus) return;
    const intent = viewport.current?.beginNavigation();
    if (!intent) return;
    visitedVersion.current = messageVersionFocus;
    const current = () => sameTarget(client.getSnapshot().views[sessionId]?.target, target);
    void client.navigateMessage(sessionId, id, () => current() && intent.current()).then(found => {
      if (found) intent.commit(`message:${id}`, current);
    });
  }, [client, sessionId, messageVersionFocus, messageControls, view?.target, view?.readable, view?.history]);
  const waiting = !!submission && (['attaching', 'uploading', 'admitting'].includes(submission.phase) || !!view?.submissions?.some(value => value.messageId === submission.acceptedMessageId));
  const readingScope = useMemo(() => ({ endpoint: readingOwner.endpoint, authority: readingOwner.authority, authorityRevision: readingOwner.authorityRevision, conversation: view?.conversation_id, replay: retry?.view }), [readingOwner.endpoint, readingOwner.authority, readingOwner.authorityRevision, view?.conversation_id, retry?.view]);
  const scrollMemoryKey = useMemo(() => JSON.stringify([view?.id, readingOwner.endpoint, readingOwner.authority, readingOwner.authorityRevision, view?.conversation_id]), [view?.id, readingOwner.endpoint, readingOwner.authority, readingOwner.authorityRevision, view?.conversation_id]);
  const presentationOwner = useMemo(() => Symbol('released conversation text'), [client, sessionId, readingOwner.endpoint, readingOwner.authority, readingOwner.authorityRevision, view?.nodeId, view?.conversation_id, retry?.view]);
  const workflowView = useClientSelector(client, state => sessionId ? state.views[sessionId] : undefined, sameWorkflowView);
  const standaloneWorkflows = useWorkflowContent(client, workflowView, !scope && !readingPending && !view?.retrying && !view?.readingPreview && !view?.history?.window);
  const workflows = scope?.workflows ?? standaloneWorkflows;
  const contentView = useMemo(() => Symbol('root content view'), [view?.observation, sessionId, mode, scope?.selected]);
  const currentContentView = useRef(contentView); currentContentView.current = contentView;
  const ownsContent = useMemo(() => () => currentContentView.current === contentView && mode === 'chat' && !scope?.selected && !!view?.observation && !!sessionId && client.isAttachmentObservationCurrent(sessionId, view.observation), [contentView, mode, scope?.selected, client, sessionId, view?.observation]);
  const [eventError, setEventError] = useState<{ owner: symbol; message: string }>();
  const eventInFlight = useRef<symbol>(undefined);
  const eventReady = !!view?.readable && !view.disabled && !view.readingPreview && !historicalPending
    && !readingPending && mode === 'chat' && !scope?.selected;
  const sendExpressEvent = useMemo(() => {
    if (!eventReady || !sessionId || !view?.target || !view.observation) return undefined;
    const { target, observation } = view;
    const current = () => {
      const live = client.getSnapshot().views[sessionId];
      return ownsContent() && sameTarget(live?.target, target) && client.isAttachmentControlCurrent(sessionId, observation)
        && !live?.snapshot?.shutting_down && !live?.snapshot?.durability_failure;
    };
    return (message: string) => {
      if (!current() || eventInFlight.current === contentView) return;
      eventInFlight.current = contentView;
      setEventError(undefined);
      void client.send(sessionId, message, [], 'send', { dispatchCurrent: current }).catch(cause => {
        if (current()) setEventError({ owner: contentView, message: cause instanceof Error ? cause.message : String(cause) });
      }).finally(() => {
        if (eventInFlight.current === contentView) eventInFlight.current = undefined;
      });
    };
  }, [client, contentView, eventReady, ownsContent, sessionId, view?.observation, view?.target]);
  const ownsHistory=()=>{
    if(!view?.readingPreview||!view.history?.page.source_cut||currentContentView.current!==contentView||mode!=='chat'||scope?.selected)return false;
    const state=client.getSnapshot(),current=state.views[view.id];
    return state.generation===view.generation&&current?.nodeId===view.nodeId&&isDurableColdRead(current)
      &&current.preview?.history.page.source_cut===view.history.page.source_cut;
  };
  const inspectable = !!view && !readingPending && !view.retrying && !scope?.selected
    && (!view.readingPreview || readingOwner.connected && readingOwner.coldReadable && view.conversation_id === readingOwner.conversation);
  const inspect = useToolTraceNavigation(locator => view ? client.locateToolTrace(view.id, locator) : Promise.resolve(false), onMode, inspectable, JSON.stringify([sessionId, view?.nodeId, view?.conversation_id, view?.generation, view?.target?.attachment_id]));
  const readingEntries = useMemo(() => view ? transcriptPresentation(view.history, view.transcript) : [], [view?.history, view?.transcript]);
  const keepCompactions = mode === 'chat' && !scope?.selected && readingOwner.wanted && !!view && !view.retrying && (!view.readingPreview || view.observing);
  const checkpoints = useCompactionHistory(client, sessionId, keepCompactions && !readingPending, { owner: presentationOwner, keep: keepCompactions });

  const initialTrace = mode === 'trajectory' ? view?.trace : undefined;
  useEffect(() => {
    if (!view?.readable || view.retrying || view.readingPreview || scope?.selected) return;
    void (mode === 'chat' ? client.loadInitialHistory(view.id) : client.loadInitialTrace(view.id)).catch(() => {});
  }, [client, mode, view?.id, view?.target?.attachment_id, view?.readable, view?.retrying, view?.readingPreview, scope?.selected,
    view?.history?.generation,
    initialTrace?.epoch, initialTrace?.page.next_cursor, initialTrace?.loading, initialTrace?.error]);
  useEffect(() => {
    if (mode !== 'trajectory' || !sessionId || disabled || scope?.selected || view?.retrying
      || !readingOwner.coldReadable || !readingOwner.connected) return;
    void client.loadInitialTrace(sessionId).catch(() => {});
  }, [client, sessionId, mode, disabled, scope?.selected, view?.retrying,
    readingOwner.coldReadable, readingOwner.connected, readingOwner.node, readingOwner.conversation,
    tracePreview?.conversationId, tracePreview?.cache.epoch, tracePreview?.cache.page.next_cursor, tracePreview?.cache.loading, tracePreview?.cache.error]);
  const liveReadable = view ? (view.readingPreview || !view.target ? true : view.readable) : !!tracePreview;
  const wrapCanvas = (contentNode: ReactNode) => (
    <ConversationRunCanvasHost
      client={client}
      sessionId={sessionId}
      conversationId={view?.conversation_id ?? readingOwner.conversation}
      attachmentTarget={view && !view.readingPreview ? view.target : undefined}
      attachmentObservation={view && !view.readingPreview ? view.observation : undefined}
      ownerCurrent={liveReadable && !view?.retrying}
      liveCheckpointCut={workflowView?.checkpoint?.read_cut}
      historyNodeId={view?.nodeId ?? readingOwner.node}
      historyCut={tracePreview?.cache.page.read_cut ?? view?.trace?.page.read_cut ?? undefined}
      traceCache={tracePreview?.cache ?? view?.trace}
      inlineRuns={workflowView?.snapshot?.workflows?.runs}
      liveRuns={workflows.currentSnapshot?.runs}
      liveRunsCurrentCut={workflows.isCurrentCut}
      liveWorkflowView={!scope && !readingPending && !view?.retrying && !view?.readingPreview && !view?.history?.window ? workflowView : undefined}
      pendingInteractions={view?.pending_interactions}
    >
      {contentNode}
    </ConversationRunCanvasHost>
  );
  const needsPrefix = mode === 'trajectory' && !!view?.hasBranches && view.readable
    && !view.retrying && !view.readingPreview && !!view.trace && view.trace.page.next_cursor == null;
  const prefixReady = !needsPrefix || view?.trace?.lineageCursor !== undefined || !!view?.trace?.error || !!view?.trace?.lineageError;
  useEffect(() => {
    if (needsPrefix && !prefixReady && !view?.trace?.loading && sessionId) void client.loadLineageTrace(sessionId);
  }, [client, sessionId, needsPrefix, prefixReady, view?.trace?.loading, view?.trace?.epoch, view?.conversation_id]);
  const searchTrace = useCallback((query: string, before: string | null, current: () => boolean) => sessionId
    ? client.searchTrace(sessionId, query, before, current) : Promise.resolve(undefined),
  [client, sessionId, readingOwner.node, readingOwner.conversation, readingOwner.connected, readingOwner.coldReadable]);
  const readTraceLive = useCallback<import('../trajectory/useTraceLive').TraceLiveReader>((request, tool, after, current) => sessionId
    ? client.readTraceLive(sessionId, request, tool, after, current) : Promise.resolve(undefined),
  [client, sessionId, view?.target?.attachment_id]);
  const activeFlight = view?.readingPreview || view?.retrying || view?.history?.window ? undefined : view?.attempt?.in_flight;
  const messageHistory = switchVersion && view && (view.observing || !view.readingPreview) && !view.retrying
    ? { versions, switchVersion, disabled: view.disabled || !view.safe || historicalPending } : undefined;
  const currentLedger = mode === 'trajectory' && !tracePreview && view?.trace ? <Trajectory key={view.conversation_id} cache={view.trace} offline={!readingOwner.connected} conversationId={view.conversation_id} searchTrace={searchTrace} flight={activeFlight ?? undefined} readLive={view.readable && !view.readingPreview && !view.retrying ? readTraceLive : undefined} onLatest={() => void client.returnToLatestTrace(view.id).then(() => client.loadInitialTrace(view.id))} onSelect={id => client.selectTrace(view.id, id)} onLoadDetail={id => { if (readingOwner.connected) void client.loadTraceDetail(view.id, id); }} onRetryDetail={id => { void client.loadTraceDetail(view.id, id, { force: true }); }} loadEarlier={before => void client.loadEarlierTrace(view.id, before).catch(() => {})}
        messageHistory={messageHistory}/> : undefined;
  const owner = JSON.stringify([sessionId, mode, readingOwner.endpoint, readingOwner.authority, readingOwner.authorityRevision, client.getSnapshot().generation]);
  type VersionFrame = { conversation: string; body: ReactNode };
  const released = useRef<(VersionFrame & { client: AppServerClient; owner: string; alternate?: VersionFrame; destination?: string })>(undefined);
  const last = released.current;
  const sameReader = last?.client === client && last.owner === owner && readingOwner.connected;
  if (!sameReader) released.current = undefined;
  const destination = versionDestination ?? (sameReader && messageVersionFocus?.conversationId === last.destination ? last.destination : undefined);
  const liveBody = view?.readable && !view.retrying && !view.readingPreview
    && (mode === 'chat' || !!view.trace && prefixReady);
  const cachedDestination = sameReader && last.alternate?.conversation === destination ? last.alternate : undefined;
  const destinationPreview = mode === 'chat' && !!destination && !cachedDestination && view?.conversation_id === destination
    && view.readingPreview && !readingPending && !view.history?.error && readingEntries.some(entry => entry.item.type === 'message');
  if (destination && sameReader && sessionId && !client.getSnapshot().views[sessionId]?.error && !view?.trace?.error
    && !destinationPreview && (!liveBody || view.conversation_id !== destination)) {
    last.destination = destination;
    const frame = cachedDestination ?? last;
    return wrapCanvas(<div inert style={{ display: 'contents' }}>{frame.body}</div>);
  }
  const present = (body: ReactNode) => {
    const provisional = !sameReader && view && destination && view.conversation_id !== destination;
    if (view && (liveBody || provisional || destinationPreview)) {
      const alternate = sameReader && last.conversation !== view.conversation_id
        ? { conversation: last.conversation, body: last.body } : released.current?.alternate;
      released.current = { client, owner, conversation: view.conversation_id, body, alternate,
        destination: provisional || destinationPreview ? destination : undefined };
    }
    return wrapCanvas(<div inert={!!provisional} style={{ display: 'contents' }}>{body}</div>);
  };
  if (currentLedger) return present(currentLedger);
  if (sessionId && tracePreview) return wrapCanvas(<Trajectory key={tracePreview.conversationId} onLatest={() => void client.returnToLatestTrace(sessionId)} messageHistory={view?.conversation_id === tracePreview.conversationId ? messageHistory : undefined} cache={tracePreview.cache} offline={!readingOwner.connected} conversationId={tracePreview.conversationId} searchTrace={searchTrace} onSelect={id => client.selectTrace(sessionId, id)} onLoadDetail={id => { if (readingOwner.connected) void client.loadTraceDetail(sessionId, id); }} onRetryDetail={id => { void client.loadTraceDetail(sessionId, id, { force: true }); }} loadEarlier={() => void client.loadEarlierTrace(sessionId).catch(() => {})}/>);
  if (mode === 'trajectory') {
    if (!sessionId) return null;
    return wrapCanvas(
      <section className="flex flex-1 flex-col items-center justify-center p-6 text-sm text-muted-foreground" aria-label={tx('trajectory:view.trajectory')}>
        {readingOwner.loading && !waiting ? (
          <p role="status">{tx('trajectory:state.loading')}</p>
        ) : !readingOwner.connected ? (
          <p role="status">{tx('trajectory:state.offline')}</p>
        ) : readingOwner.error ? (
          <TraceErrorNotice error={readingOwner.error} />
        ) : (
          <p role="status">{tx(readingOwner.wanted || readingOwner.coldReadable ? 'trajectory:state.empty' : 'trajectory:state.unavailable')}</p>
        )}
      </section>,
    );
  }
  if (!view) return sessionId ? <ChatViewport latestLabel={tx('agent:agent-transcript.return-to-latest')}>
    {readingOwner.loading && !waiting && <div className="h-[2px] w-full bg-muted animate-pending-reveal motion-reduce:animate-none" role="status" aria-label={tx('common:activity.loading')}/>}
    <PendingMessage client={client} sessionId={sessionId}/>
  </ChatViewport> : null;
  return present(<JournalSourceProvider presentationOwner={presentationOwner} historical={view.readingPreview || !!view.history?.window} content={view.content} messages={view.messages} transcript={view.transcript} history={view.history?.page} source={readingPending ? undefined : view.readingPreview&&view.history?.page.source_cut?{client,sessionId:view.id,nodeId:view.nodeId,historyCut:view.history.page.source_cut,cut:()=>undefined,owned:ownsHistory}:view.target ? {client,target:view.target,nodeId:view.nodeId,collections:view.collections,cut:()=>client.getSnapshot().views[view.id]?.checkpoint?.read_cut,owned:ownsContent} : undefined}><ToolInspectionContext value={inspect}><ChatViewport chromeVisible={!scope?.selected} ref={viewport} key={view.id} resetKey={readingScope} memoryKey={scrollMemoryKey} latestLabel={tx('agent:agent-transcript.return-to-latest')}
      overlay={<>{!readingPending && <TurnNavigator key={`rail:${view.id}:${view.target?.attachment_id}`} previewCurrent={previewCurrent} client={client} sessionId={view.id} active={active} onLatest={() => viewport.current?.returnToLatestTurn()} onNavigate={turn=>{
        let clientIntent: number | undefined;
        const clientCurrent = () => {
          const current = client.getSnapshot().views[view.id];
          return current?.turnNavigation?.intent === clientIntent && (view.target
            ? current?.target === view.target && current.attachment === 'attached'
            : current?.passiveHistory === 'observing' && current.nodeId === view.nodeId && current.nodeConversationId === view.conversation_id && current.attachmentIntentRevision === view.revision && client.getSnapshot().generation === view.generation);
        };
        const intent=viewport.current?.beginNavigation(() => { if (clientCurrent()) client.invalidateReading(view.id); });
        if(intent){
          const work=client.navigateTurn(view.id,turn,intent.current);
          clientIntent=client.getSnapshot().views[view.id]?.turnNavigation?.intent;
          void work.then(committed=>{if(committed)intent.commit(turnAnchor(committed.id),clientCurrent);});
        }
      }}/>}<SessionPanel key={view.id} client={client} sessionId={view.id}/></>}
      latestTurn={view.attempt && ['admitted','running'].includes(view.attempt.phase.type) ? turnAnchor({conversation_id:view.conversation_id,attempt_id:view.attempt.attempt_id,attempt_id_source:view.attempt.attempt_id_source}) : undefined}
      initialHistoryLoading={readingPending || view.history?.initialLoading} historical={!!view.history?.window} onLatest={() => { client.returnToLatest(view.id); if (!view.readingPreview) void client.loadInitialHistory(view.id); }} onActiveTurn={setActive}
      onReachTop={!readingPending && !view.retrying && !view.history?.initialLoading && !view.history?.loading && view.history?.page.next_cursor != null ? () => { viewport.current?.beginNavigation(); void (view.readingPreview ? client.loadEarlierPreview(view.id) : client.loadEarlier(view.id)).catch(() => {}); } : undefined}>
      <ExpressEventContext value={sendExpressEvent}>
      {(view.messages.length > 0 || !!view.transcript.entries?.length || !waiting) && <AgentTranscript searchHit={searchHit} accepted={[...(view.submissions ?? []), ...(view.sendingSubmissions ?? [])].filter(value => value.messageId !== submission?.acceptedMessageId && value.placement !== 'queued')} retrying={view.retrying} compactions={checkpoints.markers.map(({ head, command }) => ({ head, content: <CompactionCheckpoint head={head} title={command ? tx('agent:context.command-title') : undefined}/> }))} contextActivity={!readingPending && !view.retrying && !view.readingPreview && <ContextSeat key={`${view.id}:${view.target?.attachment_id}`} client={client} sessionId={view.id}/>} liveAttempt={client.isAttachmentControlCurrent(view.id, view.observation)} snapshot={view} workflows={!readingPending && !view.retrying && !view.readingPreview && !view.history?.window ? workflows.snapshot : undefined} history={view.history} loadLater={readingPending ? undefined : () => view.readingPreview ? client.loadLaterPreview(view.id) : client.loadLater(view.id)} loadEarlier={readingPending ? undefined : () => { viewport.current?.beginNavigation(); void (view.readingPreview ? client.loadEarlierPreview(view.id) : client.loadEarlier(view.id)).catch(() => {}); }} lineageSwitchSafe={view.safe} forking={forking} historicalDisabled={view.disabled || historicalPending} onHistorical={onHistorical} pause={view.retrying ? undefined : pause}
        editedMessage={view.retrying ? retry?.edited : undefined}
        userMessageHistory={messageControls && (view.observing || !view.readingPreview) && !view.retrying ? {
          versions, retry: onRetryMessage, switchVersion,
        } : undefined}/>}
      </ExpressEventContext>
      {eventError?.owner === contentView && <p role="alert">{eventError.message}</p>}
      {(checkpoints.earlier || checkpoints.later || checkpoints.error) && <div data-compaction-history-navigation="">
        {checkpoints.earlier && <Button variant="ghost" onClick={checkpoints.earlier}>{tx('agent:context.earlier-summaries')}</Button>}
        {checkpoints.later && <Button variant="ghost" onClick={checkpoints.later}>{tx('agent:context.later-summaries')}</Button>}
        {checkpoints.error && <p role="alert">{checkpoints.error} <Button variant="ghost" onClick={checkpoints.retry}>{tx('agent:context.retry-summary')}</Button></p>}
      </div>}
      {view.configurationObservation?.error && <div className="flex flex-col gap-[20px] pb-[16px] w-full max-w-[var(--dsh-chat-content-width)] mx-auto"><p role="alert">{view.configurationObservation.error}</p></div>}

      {workflows.error && <p role="alert">{workflows.error}</p>}
      <PendingMessage client={client} sessionId={view.id}/>
      </ChatViewport></ToolInspectionContext></JournalSourceProvider>);
}
export function ConversationDocks({ client, sessionId, disabled }: { client: AppServerClient; sessionId: string; disabled: boolean }) {
  const first = useSyncExternalStore(firstSubmissions(client).subscribe, () => firstSubmissions(client).session(sessionId));
  const todoEvidence = (view: SessionView) => {
    const frontier = view.checkpoint?.collections.find(value => value.domain === 'todos.todos');
    return frontier && JSON.stringify([frontier.revision, frontier.total, frontier.loaded, frontier.next_offset]);
  };
  const view = useClientSelector(client, state => state.views[sessionId], (a, b) => a === b || !!a && !!b &&
    a.target === b.target && a.attachmentObservation === b.attachmentObservation && a.submissions === b.submissions && a.sendingSubmissions === b.sendingSubmissions && a.snapshot?.goal === b.snapshot?.goal && a.snapshot?.todos === b.snapshot?.todos &&
    a.snapshot?.inbound === b.snapshot?.inbound && a.snapshot?.transcript === b.snapshot?.transcript &&
    a.snapshot?.message_descriptors === b.snapshot?.message_descriptors && a.checkpoint?.read_cut.source_cut?.read.mutation_revision === b.checkpoint?.read_cut.source_cut?.read.mutation_revision &&
    activeAttempt(a.snapshot) === activeAttempt(b.snapshot) && todoEvidence(a) === todoEvidence(b));
  const content = useComposerContent(client, view);
  const queue = useFollowups(client, view);
  if (!view) return null;
  const queuedSubmissions = [
    ...(view.submissions ?? []).filter(value => value.messageId !== first?.acceptedMessageId && value.placement === 'queued'),
    ...(view.sendingSubmissions ?? []).filter(value => value.placement === 'queued'),
  ];
  return <>
    {content.error && <p role="alert">{content.error}</p>}
    <TodoDock state={todoDock(content.snapshot, content.todoLoaded ? undefined : view.checkpoint?.collections.find(value => value.domain === 'todos.todos'))}/>
    <GoalDock state={goalDock(content.snapshot)} observation={view.snapshot?.goal ?? undefined} disabled={disabled} mutate={(expected, mutation) => client.controlGoal(view.id, expected, mutation)} loadObjective={expected => client.goalObjective(view.id, expected)}/>
    <QueueDock inspection={{ client, view }} disabled={disabled} observation={view.snapshot?.inbound} readCut={view.checkpoint?.read_cut.source_cut?.read} edit={(expected, text) => client.editInbound(view.id, expected, text)} remove={expected => client.removeInbound(view.id, expected)} steer={expected => client.steerInbound(view.id, expected)} attachmentMetadata={key => client.uploadAttachmentMetadata(view.id, key)} {...queue} submissions={queuedSubmissions} running={activeAttempt(view.snapshot)}/>
  </>;
}

export function ConversationTotals({ client, sessionId }: { client: AppServerClient; sessionId: string }) {
  const facts = useClientSelector(client, state => {
    const view = state.views[sessionId];
    const current = state.connection === 'connected' && view?.attachment === 'attached';
    const attaching = view?.attachment === 'attaching';
    const waitingForCheckpoint = current && !view.snapshot && (view.observationState === 'attached' || view.observationState === 'checkpointLoading');
    const observing = view?.passiveHistory === 'observing' && state.connection === 'connected';
    const preview = attaching || waitingForCheckpoint || observing ? view.statisticsPreview : undefined;
    return { preview: attaching || observing ? preview : undefined, nodeId: view?.nodeId, generation: state.generation,
      inherited: observing && !!view.preview && view.preview.history.page.source_cut?.inherited_through !== '0',
      target: current && view.snapshot ? view.target : undefined, observation: current && view.snapshot ? view.attachmentObservation : undefined,
      statistics: preview?.statistics ?? (observing ? undefined : view?.snapshot?.transcript.statistics),
      occupancy: preview?.occupancy ?? (current || attaching ? view?.snapshot?.context?.occupancy : undefined) };
  }, shallowEqual);
  return <JournalSourceProvider source={facts.target&&facts.observation ? {
    client,target:facts.target,nodeId:facts.nodeId,cut:()=>client.getSnapshot().views[sessionId]?.checkpoint?.read_cut,
    owned:()=>!!facts.observation&&client.isAttachmentObservationCurrent(sessionId,facts.observation),
  }:facts.preview ? {
    client, sessionId, nodeId:facts.preview.nodeId, cut:()=>facts.preview?.cut,
    owned:()=>client.getSnapshot().generation===facts.generation && isDurableColdRead(client.getSnapshot().views[sessionId])
      && client.getSnapshot().views[sessionId]?.statisticsPreview===facts.preview
      && client.getSnapshot().views[sessionId]?.nodeId===facts.nodeId,
  }:undefined}><ConversationStats statistics={facts.statistics} occupancy={facts.occupancy}
    load={facts.inherited ? () => client.loadHistoryStatistics(sessionId) : undefined}/></JournalSourceProvider>;
}

function ConversationSkeleton({ label, phase }: { label: string; phase?: string }) {
  return <div className="grid gap-[0.7em] w-[min(100%,32rem)] py-[0.5em] animate-pending-reveal motion-reduce:[animation-timing-function:step-end] [&_span]:h-[0.75em] [&_span]:rounded-[0.25em] [&_span]:bg-[linear-gradient(100deg,transparent_30%,var(--muted)_50%,transparent_70%)_100%_0/240%_100%_var(--muted)] [&_span]:animate-pending-sweep motion-reduce:[&_span]:animate-none [&_span:nth-child(2)]:w-[86%] [&_span:last-child]:w-[57%]" role="status" aria-label={label} data-first-submission={phase}>
    <span aria-hidden="true"/><span aria-hidden="true"/><span aria-hidden="true"/>
  </div>;
}

export function PendingMessage({ client, sessionId }: { client: AppServerClient; sessionId: string }) {
  const tx = useTranslation();
  const flow = useSyncExternalStore(firstSubmissions(client).subscribe, () => firstSubmissions(client).session(sessionId));
  const submissions = useClientSelector(client, state => state.views[sessionId]?.history?.window ? undefined : state.views[sessionId]?.submissions);
  const accepted = submissions?.find(value => value.messageId === flow?.acceptedMessageId);
  if (!flow || !['attaching', 'uploading', 'admitting'].includes(flow.phase) && !accepted) return null;
  const text = accepted?.content ? accepted.content.flatMap(value => value.type === 'text' ? [value.text] : []).join('\n') : flow.draft.text;
  return <div className="flex flex-col gap-[20px] pb-[16px] w-full max-w-[var(--dsh-chat-content-width)] mx-auto" data-pending-message="" data-provisional-message-id={accepted?.messageId} data-chat-anchor-key={accepted ? 'message:' + accepted.messageId : undefined}>
    <UserMessage label={tx('agent:message.your-message')} attachments={flow.attachments.length > 0 ? flow.attachments.map(file => file.type.startsWith('image/')
      ? <AttachmentCard key={file.id} name={file.name} image/>
      : <MessageFile key={file.id} name={file.name} bytes={file.size}/>) : undefined}>{text !== '' ? <div className="whitespace-pre-wrap wrap-anywhere">{text}</div> : undefined}</UserMessage>
    <AssistantMessage label={tx('agent:message.assistant-response')}><ConversationSkeleton label={tx('agent:submission.sending')} phase={flow.phase}/></AssistantMessage>
  </div>;
}
