import type { MessageSearchHit } from '../../../../protocol/app-server/v107';
import { McpToolsProvider } from './McpCall';
import { DraftImage } from '../composer/ComposerAttachments';
import {isPlainMessageKind} from '../../../../protocol/app-server/message-kind';
import { ConfigurationChangeRow, hasConfigurationChangeRow } from './ConfigurationChangeRow';
import { WorkflowRunPanel } from './WorkflowRunPanel';
import { workflowKey } from '../../bindings/workflow-children';
import { InteractionAudit, RecordedQuestionReply } from './InteractionAudit';
import { attemptOwnerKey } from '../../../../protocol/app-server/attempt-identity';
import { sameToolOccurrence } from '../../../../protocol/app-server/projection';
import { statusIdentity } from '../../../../protocol/app-server/projection';
import { pendingInbound, queueRows } from '../../bindings/composer-context';
import { PeerProvider } from './PeerSession';
import { InboundDisclosure, isUserBubble, PeerMessage } from './InboundMessage';
import { AgentConversationContext, useSubagents } from './subagent-context';
import { toolCard } from '../../bindings/tools';
import { useConversationPreferences } from '../conversation-preferences';
import { LiveContinuation } from './LiveContinuation';
import { useTranslation } from '../../locale/react';
import { Fragment, cloneElement, useContext, useMemo, useRef, useState, type ReactElement, type ReactNode } from 'react';
import { modelRecovery, retryMessageId, stoppedDraft, stoppedTurn } from '../../bindings/model-retry';
import { useModelRetryFeedback } from './ModelRetry';
import { turnPresentation } from '../../bindings/turn-presentation';
import { compactionPlacement } from '../../bindings/compaction-placement';
import { approvalProcessEntries, isFinalTurnDescriptor, isFinalTurnMessage, steeringBoundaries, turnProcesses } from '../../bindings/turn-process';
import { headStepSeatKey, messageStepKey, stepMemberKey, stepActivity, stepGroups, type StepPiece, type StepMember, type StepMessageHead } from '../../bindings/step-groups';
import { StepGroup, type StepActivity } from '../../presentation/agent/StepGroup';
import { TurnError } from '../../presentation/agent/TurnError';
import { PausedStatus, RunningStatus } from '../../presentation/agent/RunningStatus';
import { TurnProcess } from '../../presentation/agent/TurnProcess';
import type { RuntimeClientSnapshot, RuntimeClientMessageDescriptor, CompletedResponseView, RuntimeClientTranscriptEntry, MessageBlock, InFlightBlock, AssistantContentBlock, UserContentBlock, ForegroundToolExecution, CanonicalContentLocator } from '../../../../protocol/app-server/v107';
import { conversation } from '../../bindings/projection';
import { agentStatusPlacement, isContextInjection, isRoutineStatus, statusesAt, stepInjections } from '../../bindings/agent-status';
import { TranscriptContinuation } from './TranscriptContinuation';
import { AgentStatusAnnotation } from './AgentStatus';
import { Message, Content } from './Message';
import { Button } from '@/components/ui/button';
import { OriginalViewer } from './OriginalViewer';
import { messageContinuation, originalMessageText, useMessageBlocks } from './message-blocks';
import { AssistantMessage, UserMessage, MessageFile } from '../../presentation/agent/Message';
import type { Submission } from '../../client/contracts';
import { TurnDeliveries } from './TurnDeliveries';
import { TurnChanges } from './TurnChanges';
import { CreatedTasks } from '../scheduler/CreatedTasks';
import { descriptorTranscriptPosition, turnDeliveries } from '../../bindings/present';
import { Tool, ToolDisclosureContext, type ToolDisclosureChoice } from './Tool';
import { deferredToolDescriptors } from '../../bindings/deferred-tools';
import { canonicalLocatorKey, messageSource } from '../../../../protocol/app-server/content-identity';
import { transcriptPresentation, entryIdentity, turnAnchor, type TranscriptCache } from '../../client/transcript';
import type { ResponseAction } from '../commands/native';
import { CopyMessage, MessageTime, TurnTail } from './TurnTail';
import { turnTailCss } from './turnTailCss';
import { chatCss } from '../../presentation/agent/chatCss';
import { messageContentBinding, useContentSource } from './ObservationSource';
import { SourceContent } from './SourceContent';
import { AssistantMarkdown } from '../../presentation/markdown/AssistantMarkdown';
import { MarkdownText } from '../../presentation/markdown/MarkdownText';
import { FileLinks, FileMentionsContext, producedFileMentions, type MarkdownFileMentions } from '../../presentation/markdown/FileLinks';
import { useFlowHidden } from '../../presentation/agent/flow-motion';
import type { RuntimeClientProjectionHeadView } from '../../../../protocol/app-server/v107';
import { UserMessageEditor, UserMessageVersions, type UserMessageVersionLabels } from './UserMessageVersions';
import { useUserMessageEdit, type UserMessageHistory } from './user-message-edit';
import type { ResponseRetry } from './response-retry';
/** Standalone Tool-result bodies are suppressed: the native call projection
 * already renders their content beside the call. Context injections are
 * Harness hidden rows in every work-detail mode. Suppressing a body does not
 * erase the entry's authoritative transcript position, so a `PostToolBatch`
 * annotation anchored there still renders in place — as an annotation-only slot. */
const hasBody = (entry: RuntimeClientTranscriptEntry) => entry.item.type === 'configuration_applied'
  ? hasConfigurationChangeRow(entry.item.change)
  : entry.item.type !== 'message' || entry.item.message.role !== 'tool' && !isContextInjection(entry.item.message);
const noopReveal = () => {};
function turnProcessControl(owner: string | undefined, element: HTMLElement): HTMLElement | null {
  if (owner === undefined) return null;
  return [...element.ownerDocument.querySelectorAll<HTMLElement>('[data-turn-process]')]
    .find(control => control.dataset.turnProcess === owner && !element.contains(control)
      && control.closest('[hidden], [inert]') === null) ?? null;
}
function MessageSeat({ id, hidden, owner, turnOwner, reveal, onReveal, prefix, suffix, bodyHidden, message, inbound, tools, actions, editor, blocks, streaming, reasoningHidden, other }: {
  id: string; hidden?: boolean; owner?: string; turnOwner?: string; reveal?: string; onReveal?: () => void; prefix?: ReactNode; suffix?: ReactNode; bodyHidden?: boolean;
  inbound?: RuntimeClientTranscriptEntry['inbound']; message?: MessageBlock; tools?: ForegroundToolExecution[]; actions?: ReactNode; editor?: ReactNode; blocks?: InFlightBlock[]; streaming?: boolean; reasoningHidden?: boolean; other?: ReactNode;
}) {
  const focusProcess = (element: HTMLElement) => turnProcessControl(owner, element);
  const seatRef = useFlowHidden(!!hidden, onReveal ?? noopReveal, false, focusProcess);
  const bodyRef = useFlowHidden(!!bodyHidden, onReveal ?? noopReveal, false, focusProcess);
  return <div ref={seatRef} className={chatCss.flow} data-chat-anchor-key={id} data-chat-turn-owner={turnOwner} data-turn-process-owner={owner} data-response-reveal={reveal}>
    {prefix}<div ref={bodyRef} className={chatCss.flow}>{message ? <Message message={message} inbound={inbound} tools={tools} actions={actions} editor={editor} blocks={blocks} streaming={streaming} reasoningHidden={reasoningHidden}/> : other}</div>{suffix}
  </div>;
}
export interface RequestFeedback {
  messageSteps?: ReadonlyMap<string, string>;
  messages: ReadonlyMap<string, ReactNode>;
  attempts: ReadonlyMap<string, ReactNode>;
}

type FlowRow = ReactElement<{ hidden?: boolean; 'data-chat-trailing-process'?: boolean; 'data-chat-after-process'?: boolean }>;
function withProcessSpacing(rows: (FlowRow | null)[]) {
  let afterProcess = false;
  return rows.map(row => {
    if (!row || row.props.hidden || row.type === TranscriptContinuation) return row;
    const next = afterProcess ? cloneElement(row, { 'data-chat-after-process': true }) : row;
    afterProcess = !!row.props['data-chat-trailing-process'];
    return next;
  });
}
export function AgentTranscript({ searchHit, snapshot, history, accepted = [], retrying = false, loadEarlier, loadLater, onHistorical, historicalDisabled, forking, lineageSwitchSafe = false, userMessageHistory, editedMessage, requestFeedback: suppliedFeedback, liveAttempt = true, compactions = [], contextActivity, workflows, pause }: { searchHit?: MessageSearchHit; snapshot: Pick<RuntimeClientSnapshot, 'messages' | 'attempt' | 'transcript' | 'statuses' | 'conversation_id'> & Partial<Pick<RuntimeClientSnapshot,'message_descriptors'|'pending_interactions'|'inbound'|'capabilities'>>; history?: TranscriptCache; accepted?: readonly Submission[]; retrying?: boolean; loadEarlier?: () => void; loadLater?: () => void | Promise<void>; onHistorical?: (action: ResponseAction, response: CompletedResponseView) => void; historicalDisabled?: boolean; forking?: CompletedResponseView; lineageSwitchSafe?: boolean; userMessageHistory?: UserMessageHistory; editedMessage?: ResponseRetry['edited']; requestFeedback?: RequestFeedback; liveAttempt?: boolean; compactions?: readonly { head: RuntimeClientProjectionHeadView; content: ReactNode }[]; contextActivity?: ReactNode; workflows?: RuntimeClientSnapshot['workflows']; /** Waiting or stopping label from the session activity projection. */ pause?: string }) {
  const tx = useTranslation();
  const receiver = useContext(AgentConversationContext);
  const openFile = useContext(FileLinks);
  const isUser = (message: MessageBlock): message is Extract<MessageBlock, { role: 'user' }> => !receipts.has(message.id) && isUserBubble(message, receiver?.parent_agent_id);
  const messageControlsDisabled = !userMessageHistory || !!historicalDisabled || !lineageSwitchSafe;
  const { edit, open, setText, cancel } = useUserMessageEdit(messageControlsDisabled);
  const versionLabels: UserMessageVersionLabels = {
    edit: tx('agent:message-version.edit'), retry: tx('agent:message-version.retry'),
    cancel: tx('agent:message-version.cancel'), input: tx('agent:message-version.input'),
    loading: tx('agent:message-version.loading'),
  };
  const controls = (locator: CanonicalContentLocator, fallback?: CanonicalContentLocator, inline?: () => Extract<MessageBlock, { role: 'user' }>['content'] | undefined) => {
    const key = canonicalLocatorKey(locator);
    if (editedMessage && (canonicalLocatorKey(editedMessage.locator) === key
      || editedMessage.messageId != null && (locator.type === 'by_message_id' && locator.message_id === editedMessage.messageId
        || fallback?.type === 'by_message_id' && fallback.message_id === editedMessage.messageId))) {
      return { editor: editedMessage.text ? <span>{editedMessage.text}</span> : false };
    }
    if (!userMessageHistory) return {};
    const state = edit?.key === key ? edit : undefined;
    if (state?.phase === 'ready') {
      return { editor: <UserMessageEditor labels={versionLabels} disabled={messageControlsDisabled}
        editing={{ text: state.text, hasAttachments: state.hasAttachments, onText: setText }}
        onCancel={cancel} onRetry={() => userMessageHistory.retry(locator, state.text === state.original ? undefined : state.text)}/> };
    }
    const versions = userMessageHistory.versions;
    const group = versions.get(key) ?? (fallback && versions.get(canonicalLocatorKey(fallback)));
    return { actions: <>
      <UserMessageVersions labels={versionLabels} family={group}
        disabled={messageControlsDisabled} busy={state?.phase === 'loading'}
        onEdit={() => { void open(locator, inline?.()); }}
        onSwitch={userMessageHistory.switchVersion}/>
      {state?.phase === 'failed' && <span role="alert">{tx('agent:message-version.unavailable')}</span>}
    </> };
  };
  const userControls = (message: MessageBlock) => {
    if (!isUserBubble(message, receiver?.parent_agent_id)) return {};
    const inline = () => message.content.length > 0 && !messageContinuation(message, allDescriptors, page)
      && message.content.every((block, index) => {
        if (block.type !== 'text') return false;
        const binding = messageContentBinding(presentation, message.id, index);
        return !binding || !binding.deferred && new TextEncoder().encode(block.text).length === binding.content_ref.readable_end;
      }) ? message.content : undefined;
    const control = message.source === 'human' && message.kind === 'message'
      ? controls({ type: 'by_message_id', message_id: message.id }, undefined, inline) : {};
    return { editor: control.editor, actions: control.editor != null ? undefined :
      <div className={turnTailCss.actions} data-clock="start" aria-label={tx('agent:agent-transcript.message-actions')}>
        <MessageTime time={message.timestamp}/>
        <CopyMessage messageId={message.id} text={message.content.flatMap(block => block.type === 'text' ? [block.text] : []).join('')}/>
        {control.actions}
      </div> };
  };
  const [{ transcriptMode, collapseTiming, foldedReplies }] = useConversationPreferences();
  const verbose = transcriptMode === 'verbose';
  const groupedLive = transcriptMode === 'compact' || transcriptMode === 'standard';
  const { source, presentation } = useContentSource();
  const presentationClient = useRef(source?.client);
  if (source) presentationClient.current = source.client;
  const toolScope = JSON.stringify([snapshot.conversation_id, presentationClient.current?.getSnapshot().authorityId]);
  const headOwners = useRef<{ scope: string; client: typeof presentationClient.current; presentation?: symbol;
    values: Map<string, NonNullable<StepMessageHead['owner']>>;
    display: Map<string, { head: StepMessageHead; tools: ForegroundToolExecution[] }>;
  }>({ scope: toolScope, client: presentationClient.current, presentation: presentation?.owner, values: new Map(), display: new Map() });
  if (headOwners.current.scope !== toolScope || headOwners.current.client !== presentationClient.current || headOwners.current.presentation !== presentation?.owner)
    headOwners.current = { scope: toolScope, client: presentationClient.current, presentation: presentation?.owner, values: new Map(), display: new Map() };
  const canonical = conversation(snapshot);
  const mailbox = pendingInbound(snapshot);
  const waitingIds = new Set([...mailbox, ...queueRows(snapshot)].map(row => row.message.id));
  const transcript = transcriptPresentation(history, snapshot.transcript);
  const page = history?.page ?? snapshot.transcript;
  const recovery = modelRecovery(page, snapshot.transcript);
  const provenanceById = new Map(transcript.flatMap(({ cursor, item }) => item.type === 'message' && recovery.drafts.has(cursor)
    ? [[item.message.id, recovery.drafts.get(cursor)?.provenance] as const] : []));
  for (const draft of recovery.drafts.values()) {
    const id = retryMessageId(draft.step, draft.request_id);
    if (id) provenanceById.set(id, draft.provenance);
  }
  const descriptorId = (descriptor: RuntimeClientMessageDescriptor) => descriptor.identity
    ?? (descriptor.locator.type === 'by_message_id' ? descriptor.locator.message_id : undefined);
  const descriptorProvenance = (descriptor: RuntimeClientMessageDescriptor) => {
    const cursor = descriptorTranscriptPosition(descriptor, transcript, page);
    const id = descriptorId(descriptor);
    return (cursor == null ? undefined : recovery.drafts.get(cursor)?.provenance) ?? (id ? provenanceById.get(id) : undefined);
  };
  const visibleDescriptor = (descriptor: RuntimeClientMessageDescriptor) => descriptorProvenance(descriptor) !== 'superseded';
  const allDescriptors = deferredToolDescriptors(snapshot.message_descriptors ?? [], page, [], false).filter(visibleDescriptor);
  const receipts = new Map(allDescriptors.flatMap(row => row.identity && row.inbound ? [[row.identity, row.inbound] as const] : []));
  for (const entry of transcript) {
    if (entry.inbound && entry.item.type === 'message') receipts.set(entry.item.message.id, entry.inbound);
  }
  const visibleMessage = (message: MessageBlock) => !waitingIds.has(message.id) && provenanceById.get(message.id) !== 'superseded';
  const original = transcript.filter(entry => entry.item.type !== 'message' || visibleMessage(entry.item.message));
  const retainedDescriptors = history?.window ? [] : allDescriptors.filter(descriptor => descriptor.role === 'assistant' && descriptor.identity
    && headOwners.current.display.get(descriptor.identity)?.head.owner && descriptor.identity !== canonical.streaming?.message_id
    && !canonical.messages.some(message => message.id === descriptor.identity)
    && !original.some(entry => entry.item.type === 'message' && entry.item.message.id === descriptor.identity));
  const descriptorRequests = (history?.window ? deferredToolDescriptors([], page, [], true) : allDescriptors).filter(descriptor => (descriptor.completed_response || retainedDescriptors.includes(descriptor)) && descriptor.collections.some(frontier => frontier.domain.endsWith('.blocks')))
    .map(descriptor => ({ locator: descriptor.locator, offset: 0, total: descriptor.block_count }));
  const candidates = new Map([...canonical.messages.filter(visibleMessage), ...original.flatMap(entry => entry.item.type === 'message' ? [entry.item.message] : [])].map(message => [message.id, message]));
  const requests = [...candidates.values()].flatMap(message => { const request = messageContinuation(message, allDescriptors, page); return request ? [request] : []; }).concat(descriptorRequests);
  const blockPages = useMessageBlocks(requests);
  const enrich = (message: MessageBlock): MessageBlock => {
    const request = messageContinuation(message, allDescriptors, page), suffix = request && blockPages.blocks(request);
    return suffix && message.role !== 'tool' ? { ...message, content: [...message.content, ...suffix] } as MessageBlock : message;
  };
  const messages = canonical.messages.filter(visibleMessage).map(enrich), streaming = canonical.streaming;
  const loaded = original.map(entry => {
    if (entry.item.type !== 'message') return entry;
    const message = enrich(entry.item.message);
    const inbound = entry.inbound ?? receipts.get(message.id);
    return message === entry.item.message && inbound === entry.inbound ? entry : { ...entry, inbound, item: { ...entry.item, message } };
  });
  const descriptors = deferredToolDescriptors(snapshot.message_descriptors ?? [], page, loaded, !!history?.window).filter(descriptor => (!descriptor.identity || !waitingIds.has(descriptor.identity)) && visibleDescriptor(descriptor) && !isContextInjection(descriptor) && !(descriptor.identity && waitingIds.has(descriptor.identity)));
  const entries = approvalProcessEntries(loaded, descriptors, snapshot.conversation_id);
  const retryMessageIds = new Set([
    ...loaded.flatMap(entry => entry.item.type === 'message' ? [entry.item.message.id] : []),
    ...descriptors.flatMap(descriptor => descriptorId(descriptor) ?? []),
    ...(!history?.window ? [...messages.map(message => message.id), ...(streaming ? [streaming.message_id] : [])] : []),
  ]);
  const retryFeedback = useModelRetryFeedback(recovery.chains, retryMessageIds, liveAttempt);
  const requestFeedback = suppliedFeedback ?? retryFeedback;
  const retrySeat = (id: string) => requestFeedback.messageSteps?.get(id);
  const deliveries = turnDeliveries(entries, deferredToolDescriptors(snapshot.message_descriptors ?? [], page, [], !!history?.window), page);
  const turnOrdinals = new Map<string, number>();
  const turnMentionMap = new Map<string, Set<string>>();
  const recordMention = (turnKey: string, path?: string) => {
    if (!path) return;
    let set = turnMentionMap.get(turnKey);
    if (!set) { set = new Set(); turnMentionMap.set(turnKey, set); }
    set.add(path);
  };
  for (const entry of entries) {
    const owner = entry.turn_process ?? entry.completed_response?.origin ?? (entry.item.type === 'attempt_terminal' ? entry.item.turn : undefined);
    if (!owner) continue;
    const key = attemptOwnerKey(owner);
    if (!turnOrdinals.has(key)) turnOrdinals.set(key, turnOrdinals.size + 1);
    for (const tool of entry.tool_calls ?? []) {
      const card = toolCard(tool);
      if ((card.variant === 'write' || card.variant === 'edit') && card.state === 'success') recordMention(key, card.path);
    }
  }
  for (const descriptor of descriptors) {
    const owner = descriptor.turn_process ?? descriptor.completed_response?.origin;
    if (!owner) continue;
    const key = attemptOwnerKey(owner);
    for (const tool of descriptor.tool_calls) {
      const card = toolCard(tool);
      if ((card.variant === 'write' || card.variant === 'edit') && card.state === 'success') recordMention(key, card.path);
    }
  }
  for (const [key, turn] of deliveries) {
    for (const batch of turn.batches) {
      for (const item of batch.deliveries ?? []) recordMention(key, item.file.path);
      for (const item of batch.head?.items ?? []) recordMention(key, item.file?.path);
    }
  }
  const mentionKey = JSON.stringify([...turnMentionMap].filter(([, paths]) => paths.size > 0)
    .map(([key, paths]) => [key, [...paths].sort()]));
  const turnMentions = useMemo(() => {
    const mentions = new Map<string, MarkdownFileMentions>();
    if (!openFile) return mentions;
    const openLabel = (path: string) => tx('artifacts:changes.open-file-aria', { name: path.split(/[/\\]/).pop() || path });
    for (const [key, paths] of JSON.parse(mentionKey) as [string, string[]][]) mentions.set(key, producedFileMentions(paths, openFile, openLabel));
    return mentions;
  }, [mentionKey, openFile, tx]);
  const withTurnMentions = (turnKey: string | undefined, content: ReactNode) => {
    const mentions = turnKey ? turnMentions.get(turnKey) : undefined;
    return mentions ? <FileMentionsContext.Provider value={mentions}>{content}</FileMentionsContext.Provider> : content;
  };
  const deliveredTurns = new Set<string>();
  const deliveryTail = (key: string, before?: string, owner?: {conversation_id:string;attempt_id?:string|null}) => {
    const turn = deliveries.get(key);
    if (turn?.owner.outcome === 'running' || turn?.owner.outcome === 'incomplete_at_cut' || deliveredTurns.has(key)) return null;
    const batches = turn ? before == null ? turn.batches : turn.batches.filter(batch => BigInt(batch.position) < BigInt(before)) : [];
    if (!batches.length && !owner?.attempt_id) return null;
    deliveredTurns.add(key);
    const tools = [...entries.filter(entry => entry.turn_process && attemptOwnerKey(entry.turn_process) === key).flatMap(entry => entry.tool_calls ?? []),
      ...descriptors.filter(descriptor => descriptor.turn_process && attemptOwnerKey(descriptor.turn_process) === key).flatMap(descriptor => descriptor.tool_calls)];
    return <>{owner?.attempt_id && <TurnChanges conversationId={owner.conversation_id} attemptId={owner.attempt_id} turn={turnOrdinals.get(key)}/>} {!!batches.length && <TurnDeliveries conversationId={history?.page.source_cut?.read.conversation_id ?? snapshot.conversation_id} batches={batches}/>}<CreatedTasks tools={tools}/></>;
  };
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set());
  const [manualCollapsed, setManualCollapsed] = useState<ReadonlySet<string>>(new Set());
  const [stepsOpen, setStepsOpen] = useState<ReadonlySet<string>>(new Set());
  const [toolChoices, setToolChoices] = useState<ReadonlyMap<string, ToolDisclosureChoice>>(() => new Map());
  const toolDisclosure = useMemo(() => ({
    scope: toolScope, searchHit,
    choice: (key: string) => toolChoices.get(key),
    toggle: (key: string) => setToolChoices(previous => {
      const choice = previous.get(key);
      return new Map(previous).set(key, choice === 'open' || choice === 'automatic' ? 'closed' : 'open');
    }),
    openOnFailure: (key: string) => setToolChoices(previous => previous.has(key)
      ? previous : new Map(previous).set(key, 'automatic')),
  }), [toolScope, toolChoices, searchHit]);
  const toggleSteps = (keys: readonly string[]) => setStepsOpen(previous => {
    const next = new Set(previous), open = keys.some(key => previous.has(key));
    for (const key of keys) { if (open) next.delete(key); else next.add(key); }
    return next;
  });
  const openSteps = (keys: readonly string[]) => setStepsOpen(previous => {
    if (keys.every(key => previous.has(key))) return previous;
    const next = new Set(previous);
    for (const key of keys) next.add(key);
    return next;
  });
  const revealTurn = (key: string) => {
    setManualCollapsed(previous => {
      if (!previous.has(key)) return previous;
      const next = new Set(previous);
      next.delete(key);
      return next;
    });
    setExpanded(previous => {
      if (previous.has(key)) return previous;
      const next = new Set(previous);
      next.add(key);
      return next;
    });
  };

  const descriptorPositions = descriptors.flatMap(descriptor => {
    const cursor = descriptorTranscriptPosition(descriptor, entries, page);
    return cursor == null ? [] : [{ descriptor, cursor }];
  });
  const responses = [...entries.flatMap(entry => entry.completed_response ? [{ response: entry.completed_response, cursor: entry.cursor }] : []),
    ...descriptorPositions.flatMap(({ descriptor, cursor }) => descriptor.completed_response ? [{ response: descriptor.completed_response, cursor }] : [])];
  const latestResponse = responses.reduce<typeof responses[number] | undefined>((latest, row) => !latest || BigInt(row.cursor) > BigInt(latest.cursor) ? row : latest, undefined)?.response;
  const latestUser = entries.filter(entry => entry.item.type === 'message' && isUser(entry.item.message)).at(-1);
  const durableIds = new Set(entries.flatMap(entry => entry.item.type === 'message' ? [entry.item.message.id] : []));
  const durableFlow = compactionPlacement(turnPresentation(entries), compactions, entries, snapshot.transcript, history);
  const placement = agentStatusPlacement(snapshot.statuses, durableFlow.flatMap(node => node.kind === 'compaction' ? [node.marker] : []), entries);
  const process = turnProcesses(entries, placement, snapshot.conversation_id, descriptors);
  const interactionSubjects = new Map(entries.flatMap(({ item }) => item.type === 'interaction_requested' ? [[JSON.stringify([item.attempt_id, item.interaction_id]), item.subject] as const] : []));
  const questionReply = ({ item }: RuntimeClientTranscriptEntry) => {
    if (item.type !== 'interaction_settled' || item.settlement.type !== 'questionnaire_submitted') return;
    const subject = interactionSubjects.get(JSON.stringify([item.attempt_id, item.interaction_id]));
    if (subject?.type === 'questionnaire' && subject.requester.tool_id === 'tool-ask-user') return { questions: subject.questionnaire.questions, answers: item.settlement.submission.answers, time: item.timestamp };
  };
  const toldByCall = (entry: RuntimeClientTranscriptEntry) => {
    const item = entry.item;
    return item.type === 'interaction_requested' ? item.subject.type === 'questionnaire' && item.subject.requester.tool_id === 'tool-ask-user'
      : item.type === 'interaction_settled' && interactionSubjects.has(JSON.stringify([item.attempt_id, item.interaction_id]));
  };
  const runs = workflows?.runs.filter(run => run.id.conversation_id === snapshot.conversation_id) ?? [];
  const workflowDeliveries = new Map<string, { sequence: number; afterNodes: number; content: ReactNode }[]>();
  for (const { item, cursor } of entries) {
    if (item.type !== 'workflow_delivery' || item.invocation.caller !== 'workflow') continue;
    const owner = item.invocation.node.block.run;
    if (owner.conversation_id !== snapshot.conversation_id) continue;
    const key = workflowKey(owner);
    const group = workflowDeliveries.get(key) ?? [];
    group.push({ sequence: item.sequence, afterNodes: item.after_nodes,
      content: <TurnDeliveries conversationId={owner.conversation_id} batches={[{ position: cursor, head: item.head }]}/> });
    workflowDeliveries.set(key, group);
  }
  const workflowPanels = (selected: typeof runs) => selected.filter(run => !workflowDeliveries.has(workflowKey(run.id)))
    .map(run => <WorkflowRunPanel key={workflowKey(run.id)} run={run} pending={snapshot.pending_interactions}/>);
  const invocationPanels = (owner: StepMessageHead['owner'] | null, messageId?: string | null,
    tools: readonly ForegroundToolExecution[] = [], blocks: readonly (AssistantContentBlock | InFlightBlock)[] = []) =>
    workflowPanels(runs.filter(run => {
      const { origin } = run.id;
      if (owner?.conversation_id !== run.id.conversation_id || origin.type === 'scheduled' || owner.attempt_id !== origin.attempt_id) return false;
      const occurrence = origin.type === 'programmatic' ? origin.parent : origin.occurrence;
      if (occurrence) return tools.some(tool => (tool.message_id ?? messageId) === occurrence.assistant_message_id && tool.block_index === occurrence.block_index)
        || (messageId === occurrence.assistant_message_id && blocks[occurrence.block_index]?.type === 'tool_call');
      return run.tool_call_id != null && (tools.some(tool => tool.call_id === run.tool_call_id)
        || blocks.some(block => block.type === 'tool_call' && ('id' in block ? block.id : block.call_id) === run.tool_call_id));
    }));
  const transcriptPositions = [...entries.map(entry => entry.cursor), ...descriptorPositions.map(row => row.cursor)];
  const trailingCompaction = durableFlow.filter(node => node.kind === 'compaction' && transcriptPositions.every(cursor => BigInt(node.marker.head.transcript_anchor) >= BigInt(cursor))).at(-1);
  const pendingMessages = !history?.window ? messages.filter(message => !durableIds.has(message.id) && message.role !== 'tool'
    && !(message.role === 'user' && !isPlainMessageKind(message.kind))) : [];
  const activeOwner = snapshot.attempt ? { conversation_id: snapshot.conversation_id, attempt_id: snapshot.attempt.attempt_id, attempt_id_source: snapshot.attempt.attempt_id_source } : undefined;
  if (streaming && activeOwner) headOwners.current.values.set(streaming.message_id, activeOwner);
  for (const descriptor of snapshot.message_descriptors ?? []) if (descriptor.identity && descriptor.turn_process?.conversation_id === snapshot.conversation_id) headOwners.current.values.set(descriptor.identity, descriptor.turn_process);
  if (activeOwner) for (const tool of snapshot.attempt?.foreground ?? []) if (tool.message_id) headOwners.current.values.set(tool.message_id, activeOwner);
  const heads: StepMessageHead[] = pendingMessages.map(message => ({ message, owner: headOwners.current.values.get(message.id) }));
  if (!history?.window && streaming && activeOwner && !durableIds.has(streaming.message_id)) heads.push({
    message: { role: 'assistant', id: streaming.message_id, content: [] }, blocks: streaming.blocks ?? [], owner: activeOwner,
  });
  const descriptorOrder = new Map((snapshot.message_descriptors ?? []).flatMap((descriptor, index) => descriptor.identity ? [[descriptor.identity, index] as const] : []));
  for (const descriptor of retainedDescriptors) {
    const previous = headOwners.current.display.get(descriptor.identity!)!;
    const owner = headOwners.current.values.get(descriptor.identity!);
    if (!owner || !previous.head.owner || attemptOwnerKey(owner) !== attemptOwnerKey(previous.head.owner)) continue;
    if (descriptor.turn_process && (descriptor.turn_process.conversation_id !== snapshot.conversation_id || attemptOwnerKey(descriptor.turn_process) !== attemptOwnerKey(previous.head.owner))) continue;
    const request = descriptorRequests.find(request => canonicalLocatorKey(request.locator) === canonicalLocatorKey(descriptor.locator));
    const blocks = request && blockPages.blocks(request)?.filter((block): block is AssistantContentBlock => block.type !== 'uploaded_file' && block.type !== 'runtime_archive');
    const head = { ...previous.head, owner, blocks: blocks || previous.head.blocks, cursor: descriptorTranscriptPosition(descriptor, entries, page) };
    const position = descriptorOrder.get(descriptor.identity!)!;
    const before = heads.findIndex(candidate => candidate.message.id === streaming?.message_id
      || descriptorOrder.has(candidate.message.id) && descriptorOrder.get(candidate.message.id)! > position);
    heads.splice(before < 0 ? heads.length : before, 0, head);
  }
  const compactionBoundaries = new Set(compactions.flatMap(({ head }) => {
    const positions = [...transcriptPositions, ...heads.flatMap(item => item.cursor == null ? [] : [item.cursor])]
      .filter(cursor => BigInt(cursor) > BigInt(head.transcript_anchor))
      .sort((a, b) => BigInt(a) < BigInt(b) ? -1 : 1);
    return positions.slice(0, 1);
  }));
  const trailingAnchor = trailingCompaction?.kind === 'compaction' ? BigInt(trailingCompaction.marker.head.transcript_anchor) : undefined;
  const trailingHead = trailingAnchor != null && !heads.some(head => head.cursor != null && BigInt(head.cursor) > trailingAnchor)
    ? heads.find(head => head.cursor == null) : undefined;
  for (let index = 0; index < heads.length; index++) {
    const head = heads[index];
    heads[index] = { ...head, independentBefore: (head.cursor != null ? compactionBoundaries.has(head.cursor) : head === trailingHead) || !!requestFeedback?.messages.has(head.message.id) };
  }
  const retainedHeadIds = new Set(heads.map(head => head.message.id));
  for (const id of headOwners.current.values.keys()) if (!retainedHeadIds.has(id)) headOwners.current.values.delete(id);
  for (const id of headOwners.current.display.keys()) if (!retainedHeadIds.has(id)) headOwners.current.display.delete(id);
  for (const head of heads) {
    const prior = headOwners.current.display.get(head.message.id);
    const tools = new Map((prior?.tools ?? []).map(tool => [tool.block_index, tool]));
    const foreground = snapshot.attempt?.foreground?.filter(tool => tool.message_id === head.message.id) ?? [];
    for (const tool of foreground) tools.set(tool.block_index, tool);
    for (const tool of snapshot.message_descriptors?.find(descriptor => descriptor.identity === head.message.id)?.tool_calls ?? [])
      tools.set(tool.block_index, tool.state.type === 'settled' ? tool : foreground.find(live => sameToolOccurrence(live, tool)) ?? tool);
    headOwners.current.display.set(head.message.id, { head, tools: [...tools.values()] });
  }
  const headsById = new Map(heads.map(head => [head.message.id, head]));
  const steps = stepGroups(entries, entry => hasBody(entry) && !toldByCall(entry),
    entry => !!questionReply(entry) || compactionBoundaries.has(entry.cursor) || entry.item.type === 'message' && !!requestFeedback?.messages.has(entry.item.message.id),
    (id, index, text) => {
      const binding = messageContentBinding(presentation, id, index);
      return !!binding && binding.content_ref.readable_end > 0
        && (binding.deferred || new TextEncoder().encode(text).length !== binding.content_ref.readable_end);
    }, heads);
  const [lastRevealedSearchHit, setLastRevealedSearchHit] = useState<MessageSearchHit>();
  if (searchHit && searchHit !== lastRevealedSearchHit) {
    setLastRevealedSearchHit(searchHit);
    const { anchor_message_id: id, tool_occurrence: block } = searchHit;
    const entry = entries.find(row => row.item.type === 'message' && row.item.message.id === id);
    const turn = entry && process.membership.get(entry.cursor);
    if (turn) revealTurn(turn);
    if (block != null) {
      const key = JSON.stringify([toolScope, ['message', id], block]);
      setToolChoices(previous => new Map(previous).set(key, 'open'));
      for (const parts of steps.values()) for (const part of parts) {
        if (part.kind !== 'group') continue;
        const member = part.group.members.find(item => item.blocks?.includes(block)
          && ('head' in item ? item.head.message.id === id : item.entry === entry));
        if (member) openSteps([stepMemberKey(member)]);
      }
    }
  }
  const injections = stepInjections(entries, placement, steps);
  const toolsOf = (entry: RuntimeClientTranscriptEntry) => (entry.tool_calls ?? []).map(tool => history?.window || tool.state.type === 'settled' ? tool : snapshot.attempt?.foreground?.find(live => sameToolOccurrence(live, tool) && (tool.metadata_ref == null || live.metadata_ref == null || live.metadata_ref.conversation_id === tool.metadata_ref.conversation_id)) ?? tool);
  const liveGroup = (tools: readonly ForegroundToolExecution[], reasoning?: string) => {
    if (!liveAttempt) return {};
    const active = tools.filter(tool => tool.state.type !== 'settled').at(-1);
    const kind: StepActivity | 'thinking' = active ? stepActivity(active.name, active.code_mode) : 'thinking';
    return {
      running: true,
      liveActivity: kind,
      activityTitle: tx(`agent:step-process.live.${kind}`),
      detail: active ? toolCard(active).summary : reasoning?.split('\n').find(line => line.trim()),
      showDetail: transcriptMode === 'standard',
    };
  };
  const audit = (entry: RuntimeClientTranscriptEntry) => {
    if (entry.item.type === 'message') return null;
    if (entry.item.type === 'configuration_applied') return <ConfigurationChangeRow change={entry.item.change}/>;
    if (entry.item.type === 'interaction_requested' || entry.item.type === 'interaction_settled') {
      const item = entry.item;
      const settlement = entries.find(candidate => candidate.item.type === 'interaction_settled' && candidate.item.attempt_id === item.attempt_id && candidate.item.interaction_id === item.interaction_id)?.item;
      return <InteractionAudit item={item} settlement={settlement?.type === 'interaction_settled' ? settlement : undefined}/>;
    }
    return null;
  };
  // A settled Attempt's steps render in place: replies stand alone, and each
  // process group renders whole in the entry where it starts.
  const toolsOfHead = (head: StepMessageHead) => headOwners.current.display.get(head.message.id)?.tools ?? [];
  const memberTools = (member: StepMember) => 'head' in member ? toolsOfHead(member.head) : toolsOf(member.entry);
  const headBody = (head: StepMessageHead, include: readonly number[]) => <Message message={head.message} blocks={head.blocks} include={include} tools={toolsOfHead(head)} streaming={streaming?.message_id === head.message.id}/>;
  const pieces = (entry: RuntimeClientTranscriptEntry | undefined, list: readonly StepPiece[], processOpen: boolean, head?: StepMessageHead, deferCollapse = false) => list.map(piece => {
    if (piece.kind === 'reply') {
      if (entry && entry.item.type !== 'message') return null;
      const message = entry?.item.type === 'message' ? entry.item.message : head!.message;
      return <div className={chatCss.flowItem} data-chat-group-part="response" key={messageStepKey(message.id, piece.blocks[0])}>{entry ? <Message message={message} include={piece.blocks} tools={toolsOf(entry)}/> : headBody(head!, piece.blocks)}</div>;
    }
    const keys = piece.group.members.map(stepMemberKey);
    return <div className={chatCss.flowItem} hidden={!processOpen} key={piece.group.key}><StepGroup id={piece.group.key} counts={piece.group.counts} open={keys.some(key => stepsOpen.has(key))}
      direct={verbose || !groupedLive && (!entry || entry.turn_process?.outcome === 'running' || deferCollapse)}
      {...(!entry && snapshot.attempt?.phase.type === 'running' || entry?.turn_process?.outcome === 'running' ? liveGroup(piece.group.members.flatMap(memberTools), piece.group.members.flatMap(member => 'head' in member ? (member.head.blocks ?? (member.head.message.role === 'assistant' ? member.head.message.content : [])).filter(block => block.type === 'reasoning').map(block => block.text ?? '') : member.entry.item.type === 'message' && member.entry.item.message.role === 'assistant' ? member.entry.item.message.content.filter(block => block.type === 'reasoning').map(block => block.text ?? '') : []).at(-1)) : {})}
      onReveal={() => openSteps(keys)}
      onToggle={() => toggleSteps(keys)}>
      {piece.group.members.map(member => <Fragment key={'head' in member ? 'message:' + member.head.message.id : entryIdentity(member.entry)}>
        {injections.before.get(member)?.map(status => <AgentStatusAnnotation key={statusIdentity(status)} status={status}/>)}
        <div key="body">{'head' in member ? headBody(member.head, member.blocks) : member.entry.item.type === 'message'
        ? <Message message={member.entry.item.message} inbound={member.entry.inbound} include={member.blocks} tools={toolsOf(member.entry)}/> : audit(member.entry)}</div>
        {injections.after.get(member)?.map(status => <AgentStatusAnnotation key={statusIdentity(status)} status={status}/>)}
      </Fragment>)}
    </StepGroup></div>;
  });
  const messageSegments = (value: MessageBlock, blocks: (InFlightBlock | AssistantContentBlock)[], tools: ForegroundToolExecution[], { streaming = false, actions }: { streaming?: boolean; actions?: ReactNode; } = {}) => {
    const segments: {process:boolean; indices:number[]}[]=[];
    blocks.forEach((block,index)=>{
      const process=block.type==='reasoning'||block.type==='tool_call', previous=segments.at(-1);
      const blockIndex = 'block_index' in block ? block.block_index : index;
      if(previous?.process===process)previous.indices.push(blockIndex);else segments.push({process,indices:[blockIndex]});
    });
    const responseTail = segments.reduce((last,segment,index) => segment.process ? last : index, -1);
    return segments.map((segment,index)=>{
      const key=messageStepKey(value.id, segment.indices[0]);
      // Harness seats interruption chrome with the response portion; only a
      // reasoning-only partial keeps it inside its process portion.
      const last = index === (responseTail < 0 ? segments.length - 1 : responseTail);
      const message=<Message message={value} blocks={blocks} include={segment.indices} streaming={streaming} stopped={stoppedDraft(provenanceById.get(value.id)) && last} actions={last ? actions : undefined} tools={tools}/>;
      return <div className={chatCss.flowItem} data-chat-group-part={segment.process ? undefined : 'response'} key={key}>
        {segment.process ? <StepGroup id={key} counts={[]} open={stepsOpen.has(key)} direct={!groupedLive}
          {...(streaming ? liveGroup(tools, blocks.filter((block,index)=>segment.indices.includes('block_index' in block ? block.block_index : index)&&block.type==='reasoning').map(block=>'text' in block ? block.text ?? '' : '').at(-1)) : {})}
          onReveal={()=>openSteps([key])}
          onToggle={()=>toggleSteps([key])}><Fragment key={'message:' + value.id}><div key="body">{message}</div></Fragment></StepGroup> : message}
      </div>;
    });
  };
  const runningAttempt = liveAttempt && !history?.window && !!snapshot.attempt && ['admitted','running'].includes(snapshot.attempt.phase.type) ? snapshot.attempt : undefined;
  const hasOpeningInput = !history?.window && (accepted.some(s => s.placement === 'transcript') || pendingMessages.some(m => isUser(m)));
  const deferredTurnKey = useMemo(() => {
    if (collapseTiming !== 'next-input' || history?.window || runningAttempt || hasOpeningInput) return undefined;
    for (let index = entries.length - 1; index >= 0; index--) {
      const entry = entries[index];
      if (entry.item.type === 'message' && isUser(entry.item.message)) return undefined;
      const owner = entry.turn_process ?? entry.completed_response?.origin;
      if (owner) {
        const key = attemptOwnerKey(owner);
        return process.groups.get(key)?.owner.outcome === 'completed' ? key : undefined;
      }
    }
    return undefined;
  }, [collapseTiming, history?.window, runningAttempt, hasOpeningInput, entries, process.groups]);
  const steering = steeringBoundaries(entries, activeOwner && !history?.window && snapshot.attempt?.phase.type === 'running' ? attemptOwnerKey(activeOwner) : undefined);
  const processExpanded = (key: string) => verbose || steering.interrupted.has(key) || (key === deferredTurnKey ? !manualCollapsed.has(key) : expanded.has(key));
  const disclosure = (key: string) => {
    const group = process.groups.get(key)!;
    const response = entries.find(entry => entry.turn_process && attemptOwnerKey(entry.turn_process) === key && entry.completed_response)?.completed_response
      ?? descriptors.find(descriptor => descriptor.completed_response && attemptOwnerKey(descriptor.completed_response.origin) === key)?.completed_response;
    const toggle = verbose || steering.interrupted.has(key) ? undefined : () => {
      if (key === deferredTurnKey) {
        setManualCollapsed(previous => {
          const next = new Set(previous); if (next.has(key)) next.delete(key); else next.add(key); return next;
        });
      } else {
        setExpanded(previous => {
          const next = new Set(previous); if (next.has(key)) next.delete(key); else next.add(key); return next;
        });
      }
    };
    return <><TurnProcess start={group.owner.started_at ?? undefined} end={group.owner.ended_at ?? undefined} durationMs={response?.timing?.total_duration_ms ?? undefined} id={key} open={processExpanded(key)} tools={group.tools} messages={group.messages} toggle={toggle}/>{requestFeedback?.attempts.get(attemptOwnerKey(group.owner))}</>;
  };
  // Context injections are hidden rows (Agent Status has its own anchored
  // annotation): only a not-yet-durable Goal continuation remains here.
  const currentContext = messages.filter(message => message.role === 'user' && !isPlainMessageKind(message.kind) && !durableIds.has(message.id) && !isContextInjection(message));
  const latestTurn = snapshot.transcript.statistics?.latest_turn;
  const holdingTail = (() => {
    if (history?.window || runningAttempt || retrying) return false;
    const phase = snapshot.attempt?.phase;
    const needsActions = (owner: Parameters<typeof attemptOwnerKey>[0]) =>
      !latestResponse || attemptOwnerKey(latestResponse.origin) !== attemptOwnerKey(owner);
    if (phase?.type === 'settled') return phase.outcome.type === 'completed' && activeOwner && needsActions(activeOwner);
    for (let i = entries.length - 1; i >= 0; i--) {
      const turn = entries[i].turn_process;
      if (turn) return turn.outcome === 'running' && needsActions(turn);
    }
    return false;
  })();
  const startedAt = runningAttempt && (latestTurn?.attempt_id != null && latestTurn.attempt_id === runningAttempt.attempt_id ? latestTurn.started_at
    : entries.find(entry => entry.turn_process?.conversation_id === snapshot.conversation_id && attemptOwnerKey(entry.turn_process)===attemptOwnerKey({conversation_id:snapshot.conversation_id,...runningAttempt}))?.turn_process?.started_at);
  const startTime = startedAt ? Date.parse(startedAt) : undefined;
  const renderedHeaders = new Set<string>();
  const firstHeader = (key: string) => {
    if (renderedHeaders.has(key)) return false;
    renderedHeaders.add(key);
    return true;
  };
  const descriptorOwner = (descriptor: RuntimeClientMessageDescriptor) => {
    const owner = descriptor.turn_process;
    if (!owner) return null;
    const key = attemptOwnerKey(owner);
    if ((owner.outcome !== 'completed' && process.attempts.has(key)) || !firstHeader(key)) return null;
    if (process.groups.has(key)) return disclosure(key);
    return <><TurnProcess id={key} open tools={owner.tool_call_count} messages={owner.message_count}
      outcome={owner.outcome} stopped={stoppedTurn(owner.outcome, owner.cancellation_reason, owner.failure)} start={owner.started_at ?? undefined} end={owner.ended_at ?? undefined}/>
      {requestFeedback.attempts.get(key)}</>;
  };
  const descriptorCollapsed = (descriptor: RuntimeClientMessageDescriptor) => {
    const owner = descriptor.turn_process;
    return !descriptor.inbound?.followup && owner?.outcome === 'completed' && !descriptor.completed_response && !isFinalTurnDescriptor(descriptor)
      && process.groups.has(attemptOwnerKey(owner)) && !processExpanded(attemptOwnerKey(owner));
  };
  const descriptorResponse = (descriptor:RuntimeClientMessageDescriptor) => {
    const response = descriptor.completed_response;
    if (!response) return null;
    const cursor = descriptorTranscriptPosition(descriptor, entries, page);
    const blocks = blockPages.blocks({ locator: descriptor.locator, offset: 0, total: descriptor.block_count });
    const text = (blocks ?? []).flatMap(block => block.type === 'text' || block.type === 'refusal' ? [block.text] : []).join('');
    return <TurnTail text={text} response={response} latest={response === latestResponse} forking={!!forking && attemptOwnerKey(forking.origin) === attemptOwnerKey(response.origin)} onHistorical={onHistorical} disabled={historicalDisabled} lineageSwitchSafe={lineageSwitchSafe}>
      {deliveryTail(attemptOwnerKey(response.origin), cursor, response.origin)}
    </TurnTail>;
  };
  const flow: (typeof durableFlow[number] | { kind: 'descriptor'; descriptor: RuntimeClientMessageDescriptor; cursor?: string } | { kind: 'head'; head: StepMessageHead } | { kind: 'streaming'; streaming: NonNullable<typeof streaming> })[] = [...durableFlow];
  const insertAtCursor = (node: typeof flow[number], position?: string) => {
    const cursor = position == null ? undefined : BigInt(position);
    const at = cursor == null ? -1 : flow.findIndex(member => member.kind === 'entry' && BigInt(member.entry.cursor) > cursor
      || member.kind === 'process' && BigInt(member.process.control_cursor) > cursor
      || member.kind === 'compaction' && BigInt(member.marker.head.transcript_anchor) >= cursor
      || member.kind === 'head' && member.head.cursor != null && BigInt(member.head.cursor) > cursor
      || member.kind === 'descriptor' && member.cursor != null && BigInt(member.cursor) > cursor);
    flow.splice(at < 0 ? flow.length : at, 0, node);
  };
  for (const head of heads) {
    if (pendingMessages.some(message => message.id === head.message.id) || retainedDescriptors.some(descriptor => descriptor.identity === head.message.id))
      insertAtCursor({ kind: 'head', head }, head.cursor);
  }
  for (const descriptor of descriptors) {
    if (!history?.window && descriptor.identity != null && (headsById.has(descriptor.identity) || messages.some(message => message.id === descriptor.identity))) continue;
    const cursor = descriptorTranscriptPosition(descriptor, entries, page);
    insertAtCursor({ kind: 'descriptor', descriptor, cursor }, cursor);
  }
  if (streaming && !durableIds.has(streaming.message_id)) {
    flow.push({ kind: 'streaming', streaming });
  }
  type InputNode = { kind: 'accepted'; submission: Submission } | { kind: 'steer'; message: Extract<MessageBlock, { role: 'user' }> };
  const nodes: (typeof flow[number] | { kind: 'continuation' } | InputNode)[] = [...flow];
  const pendingInputs = new Set(mailbox.map(row => row.input_id).filter(Boolean));
  const inputs: InputNode[] = [];
  const steers: InputNode[] = [];
  if (!history?.window) {
    for (const { message } of mailbox) {
      if (message.source === 'human' && (message.kind == null || message.kind === 'message')) {
        steers.push({ kind: 'steer', message: { ...message, role: 'user' } });
      }
    }
    for (const submission of accepted) {
      if (submission.placement !== 'queued' && !waitingIds.has(submission.messageId) && !durableIds.has(submission.messageId)
        && !messages.some(message => message.id === submission.messageId)
        && !(submission.sendingInputId && pendingInputs.has(submission.sendingInputId))) {
        (submission.placement === 'steering' ? steers : inputs).push({ kind: 'accepted', submission });
      }
    }
  }
  if (inputs.length) {
    const at = nodes.findIndex(node => node.kind === 'streaming'
      || node.kind === 'head' && activeOwner && node.head.owner && attemptOwnerKey(node.head.owner) === attemptOwnerKey(activeOwner)
      || node.kind === 'process' && node.process.outcome === 'running');
    nodes.splice(at < 0 ? nodes.length : at, 0, ...inputs);
  }
  nodes.push(...steers);
  const pendingLabel = (sending = false) => <span className={sending ? "self-end text-xs text-muted-foreground" : "sr-only"} role="status">{tx(sending ? 'inbound:sending' : 'inbound:pending')}</span>;
  const continuation = history?.window?.newer_cursor;
  if (continuation != null && loadLater) {
    const at = flow.findIndex(node => node.kind === 'entry' && BigInt(node.entry.cursor) > BigInt(continuation)
      || node.kind === 'process' && BigInt(node.process.control_cursor) > BigInt(continuation)
      || node.kind === 'descriptor' && (node.cursor == null || BigInt(node.cursor) > BigInt(continuation))
      || node.kind === 'head' || node.kind === 'streaming');
    nodes.splice(at < 0 ? nodes.length : at, 0, { kind: 'continuation' });
  }
  const submissionBubble = (value: Submission) => {
    if (!value.content) return null;
    const files = value.content.filter(block => block.type === 'upload').map((block, index) => {
      const meta = source?.client.uploadAttachmentMetadata(block.session_id, { receipt: block });
      if (meta?.imageFile) return <DraftImage key={index} name={block.name} file={meta.imageFile} loading={false}/>;
      return <MessageFile key={index} name={block.name} bytes={meta?.bytes}/>;
    });
    const text = value.content.flatMap(block => block.type === 'text' ? [block.text] : []).join('\n');
    return <div key={'message:' + value.messageId} className={chatCss.flowItem} data-pending-message="" data-pending-steering={value.placement === 'steering' || undefined} data-chat-flow-kind="user" data-provisional-message-id={value.messageId}><MessageSeat key="seat" id={'message:' + value.messageId}
      suffix={value.placement === 'steering' && pendingLabel(!!value.sendingInputId)}
      other={<UserMessage actions={<div className={turnTailCss.actions} data-clock="start"><CopyMessage messageId={value.messageId} text={text}/></div>} label={tx('agent:message.your-message')} attachments={files.length ? files : undefined}>{text !== '' ? <div className="whitespace-pre-wrap wrap-anywhere">{text}</div> : undefined}</UserMessage>}/></div>;
  };
  const scope = useSubagents();
  const inherited = new Set<string>();
  const through = BigInt(page.inherited_through ?? 0);
  const addresses: string[] = [];
  for (const { cursor, item } of entries) {
    if (item.type !== 'message' || item.message.role !== 'user') continue;
    const { source, id } = item.message;
    if (typeof source !== 'object' || !('session' in source)) continue;
    if (BigInt(cursor) <= through) inherited.add(id);
    else addresses.push(source.session.session_id);
  }
  for (const descriptor of descriptors) {
    if (!descriptor.peer || !descriptor.identity) continue;
    const cursor = descriptorTranscriptPosition(descriptor, entries, page);
    if (through && (cursor == null || BigInt(cursor) <= through)) inherited.add(descriptor.identity);
    else addresses.push(descriptor.peer.session_id);
  }
  for (const message of pendingMessages) {
    if (message.role === 'user' && typeof message.source === 'object' && 'session' in message.source) addresses.push(message.source.session.session_id);
  }
  const content = <McpToolsProvider capabilities={snapshot.capabilities}><ToolDisclosureContext.Provider value={toolDisclosure}><div className={chatCss.column} data-chat-motion="" aria-label={tx('agent:agent-transcript.canonical-conversation')}>
    {!retrying && !history?.initialLoading && history?.page.next_cursor != null && <div className={chatCss.older}><button type="button" disabled={history.loading || !loadEarlier} onClick={loadEarlier}>
      <span aria-hidden={history.loading || undefined} className={history.loading ? chatCss.historyHidden : undefined}>{tx('agent:agent-transcript.load-earlier')}</span>
      <span aria-hidden={!history.loading || undefined} className={history.loading ? undefined : chatCss.historyHidden}>{tx('agent:agent-transcript.loading-earlier')}</span>
    </button></div>}
    {history?.error && <p role="alert">{history.error}</p>}
    {withProcessSpacing(nodes.map(node => {
      if (node.kind === 'descriptor') {
        const { descriptor } = node;
        const collapsed = descriptorCollapsed(descriptor);
        const user = descriptor.role === 'user' && descriptor.source_label === 'human' && descriptor.kind === 'message'
          ? controls(descriptor.locator, descriptor.identity
            ? { type: 'by_message_id', message_id: descriptor.identity } : undefined) : {};
        const descriptorTurnKey = descriptor.turn_process ? attemptOwnerKey(descriptor.turn_process) : descriptor.completed_response ? attemptOwnerKey(descriptor.completed_response.origin) : undefined;
        const id = descriptorId(descriptor) ?? '';
        return <section className={`${chatCss.flowItem} ${chatCss.flow}`} data-chat-group-part={descriptor.completed_response || isFinalTurnDescriptor(descriptor) ? 'response' : undefined} key={retrySeat(id) ?? canonicalLocatorKey(descriptor.locator)} data-chat-anchor-key={retrySeat(id)} data-canonical-locator={JSON.stringify(descriptor.locator)}>
          {descriptorOwner(descriptor)}
          {requestFeedback.messages.get(id)}
          {!collapsed && withTurnMentions(descriptorTurnKey, <DescriptorContent descriptor={descriptor} stopped={stoppedDraft(descriptorProvenance(descriptor))} editor={user.editor} actions={user.actions && <div className={turnTailCss.actions} data-clock="start">{user.actions}</div>}/>)}
          {descriptorResponse(descriptor)}
          {!collapsed && descriptor.tool_calls.map(tool=><Tool key={`${canonicalLocatorKey(tool.occurrence.locator)}:${tool.block_index}`} tool={tool}/>)}
          {invocationPanels(descriptor.turn_process, descriptor.identity, descriptor.tool_calls)}
        </section>;
      }
      if (node.kind === 'accepted') return submissionBubble(node.submission);
      if (node.kind === 'steer') {
        const id = 'message:' + node.message.id;
        return <div key={id} className={chatCss.flowItem} data-chat-flow-kind="user" data-pending-steering="">
          <MessageSeat key="seat" id={id} message={node.message} suffix={pendingLabel()}/>
        </div>;
      }
      if (node.kind === 'compaction') return <div className={chatCss.flowItem} key={`compaction:${node.marker.head.activation_id}`} data-chat-anchor-key={`compaction:${node.marker.head.activation_id}`} data-compaction-anchor={node.marker.head.transcript_anchor}>{node.marker.content}
        {placement.byCompaction.get(node.marker.head.activation_id)?.map(({ status }) => <AgentStatusAnnotation key={statusIdentity(status)} status={status}/>)}
      </div>;
      if (node.kind === 'continuation') return <TranscriptContinuation key="history-continuation" cursor={continuation!} loading={!!history?.loading} load={loadLater!}/>;
      if (node.kind === 'head') {
        // Native body heads and positively observed descriptor-only display
        // members share a seat until the source-owned transcript catches up.
        const head = node.head, message = head.message;
        const descriptor = allDescriptors.find(item => item.identity === message.id);
        const grouped = steps.get(headStepSeatKey(message.id));
        const tools = toolsOfHead(head);
        const panels = invocationPanels(head.owner, message.id, tools, head.blocks ?? (message.role === 'assistant' ? message.content : []));
        if (!panels.length && grouped?.length === 0 && !requestFeedback?.messages.has(message.id) && !descriptor?.completed_response) return null;
        const childUser = !!receiver && isUserBubble(message, receiver.parent_agent_id);
        const response = message.role === 'assistant' && (grouped ? grouped.some(piece => piece.kind === 'reply') : (head.blocks ?? message.content).some(block => block.type === 'text' || block.type === 'refusal'));
        const headTurnKey = head.owner ? attemptOwnerKey(head.owner) : descriptor?.turn_process ? attemptOwnerKey(descriptor.turn_process) : undefined;
        return <div className={`${chatCss.flowItem} ${chatCss.flow}`} data-chat-group-part={response ? 'response' : undefined} data-chat-flow-kind={isUser(message) ? 'user' : undefined} key={retrySeat(message.id) ?? `message:${message.id}`}><MessageSeat key="seat" id={retrySeat(message.id) ?? `message:${message.id}`} reveal={childUser ? 'always' : undefined}
          prefix={<>{requestFeedback?.messages.get(message.id)}{descriptor && descriptorOwner(descriptor)}</>}
          inbound={descriptor?.inbound} bodyHidden={descriptor && descriptorCollapsed(descriptor)} message={message.role !== 'assistant' ? message : undefined} tools={tools} {...((childUser || userMessageHistory || editedMessage) && userControls(message))}
          other={message.role === 'assistant' ? withTurnMentions(headTurnKey, grouped ? pieces(undefined, grouped, true, head) : messageSegments(message, head.blocks ?? message.content, tools, { actions: message.aborted && <StoppedActions id={message.id} blocks={head.blocks ?? message.content} time={descriptor?.turn_process?.ended_at}/> })) : undefined} suffix={descriptor && descriptorResponse(descriptor)}/>{panels}</div>;
      }
      if (node.kind === 'streaming') {
        const tools = snapshot.attempt?.foreground?.filter(tool => tool.message_id === node.streaming.message_id) ?? [];
        const grouped = steps.get(headStepSeatKey(node.streaming.message_id));
        const panels = invocationPanels(activeOwner, node.streaming.message_id, tools, node.streaming.blocks);
        if (!panels.length && grouped?.length === 0 && !requestFeedback?.messages.has(node.streaming.message_id)) return null;
        const response = grouped ? grouped.some(piece => piece.kind === 'reply') : node.streaming.blocks?.some(block => block.type === 'text' || block.type === 'refusal');
        return <div className={`${chatCss.flowItem} ${chatCss.flow}`} data-chat-group-part={response ? 'response' : undefined} key={retrySeat(node.streaming.message_id) ?? `message:${node.streaming.message_id}`}><MessageSeat key="seat" id={retrySeat(node.streaming.message_id) ?? `message:${node.streaming.message_id}`}
          turnOwner={snapshot.attempt ? turnAnchor({conversation_id:snapshot.conversation_id,attempt_id:snapshot.attempt.attempt_id,attempt_id_source:snapshot.attempt.attempt_id_source}) : undefined}
          prefix={requestFeedback?.messages.get(node.streaming.message_id)} other={grouped ? pieces(undefined, grouped, true, headsById.get(node.streaming.message_id)) : messageSegments({role:'assistant',id:node.streaming.message_id,content:[]}, node.streaming.blocks ?? [], tools, { streaming: true })}/>{panels}</div>;
      }
      if (node.kind === 'process' && node.process.outcome === 'running') return null;
      if (node.kind === 'tail') return <TurnTail key={node.key} text={node.text} response={node.response} forking={!!forking && attemptOwnerKey(forking.origin) === node.key} latest={node.response === latestResponse} onHistorical={onHistorical} disabled={historicalDisabled} lineageSwitchSafe={lineageSwitchSafe}>{deliveryTail(node.key, entries.find(entry => entry.completed_response === node.response)?.cursor, node.response.origin)}</TurnTail>;
      if (node.kind === 'process') return <div className={chatCss.flowItem} data-chat-flow-kind="turn-process" data-chat-trailing-process={!requestFeedback.attempts.has(attemptOwnerKey(node.process)) || undefined} key={node.key} data-chat-turn-owner={turnAnchor(node.process)} data-chat-anchor-key={entries.some(entry => entry.cursor === node.process.control_cursor) ? turnAnchor(node.process) : undefined}><TurnProcess id={node.key} open tools={node.process.tool_call_count} messages={node.process.message_count} outcome={node.process.outcome} stopped={stoppedTurn(node.process.outcome, node.process.cancellation_reason, node.process.failure)} start={node.process.started_at ?? undefined} end={node.process.ended_at ?? undefined}/>{requestFeedback?.attempts.get(attemptOwnerKey(node.process))}</div>;
      const entry = node.entry;
      if (entry.item.type === 'workflow_delivery') {
        const { invocation, sequence } = entry.item;
        if (invocation.caller !== 'workflow') return null;
        const key = workflowKey(invocation.node.block.run);
        const group = workflowDeliveries.get(key);
        if (!group) return null;
        const run = runs.find(candidate => workflowKey(candidate.id) === key);
        if (run && group[0].sequence !== sequence) return null;
        return <div className={`${chatCss.flowItem} ${chatCss.flow}`} key={entryIdentity(entry)}>
          {run ? <WorkflowRunPanel run={run} pending={snapshot.pending_interactions} deliveries={group}/>
            : group.find(delivery => delivery.sequence === sequence)?.content}
        </div>;
      }
      if (entry.item.type === 'attempt_terminal') {
        const turn = entry.item.turn;
        if (turn.outcome !== 'failed') return <div key={entryIdentity(entry)}>{deliveryTail(attemptOwnerKey(turn), undefined, turn)}</div>;
        const failure = turn.failure;
        const error = failure?.type === 'runtime' ? failure.error : undefined;
        const code = failure?.type === 'model' ? failure.kind : error?.type;
        const message = failure?.type === 'model'
          ? failure.kind === 'authentication' ? tx('agent:failure.auth') : failure.message
          : error?.type === 'missing_workflow_output' ? tx('agent:failure.missing-workflow-output')
          : error ? 'message' in error ? error.message : 'reason' in error ? error.reason : tx('agent:failure.malformed-tool-call-limit', { batches: error.batches })
            : tx('agent:failure.unavailable');
        return <div key={entryIdentity(entry)} data-chat-anchor-key={entryIdentity(entry)} data-chat-turn-owner={turnAnchor(turn)}>
          <TurnError title={tx('agent:failure.turn-error')} message={message} code={code}/>
          {deliveryTail(attemptOwnerKey(turn), undefined, turn)}
        </div>;
      }
      const statuses = statusesAt(placement, { messageId: entry.item.type === 'message' ? entry.item.message.id : undefined, cursor: entry.cursor });
      const key = process.membership.get(entry.cursor);
      const group = key ? process.groups.get(key) : undefined;
      const processOpen = !group || group.owner.outcome !== 'completed' || processExpanded(key!);
      const recorded = questionReply(entry);
      const reply = recorded && <RecordedQuestionReply {...recorded}/>;
      const final = !!reply || isFinalTurnMessage(entry);
      const statusOwner = (status: typeof statuses[number]) => process.attempts.get(JSON.stringify([snapshot.conversation_id, status.attempt_id]));
      const statusRows = statuses.map(status => {
        const owner = statusOwner(status), seat = owner ? process.groups.get(owner)?.seat : undefined;
        const header = seat?.kind === 'status' && seat.statusId === statusIdentity(status) && firstHeader(owner!);
        const grouped = injections.grouped.has(status);
        const bodyHidden = grouped || isRoutineStatus(status) && !!owner && process.groups.get(owner)?.owner.outcome === 'completed' && !processExpanded(owner);
        return { status, owner, header, grouped, bodyHidden, hidden: bodyHidden && !header };
      });
      const visibleStatus = statusRows.some(row => !row.bodyHidden);
      const body = !!reply || hasBody(entry) && !toldByCall(entry);
      const stepped = reply ? undefined : steps.get(entry.cursor);
      const response = entry.item.type === 'message' && entry.item.message.role === 'assistant' && (stepped ? stepped.some(piece => piece.kind === 'reply') : entry.item.message.content.some(block => block.type === 'text' || block.type === 'refusal'));
      const inbound = entry.inbound;
      const keepBody = inbound?.followup || final || (foldedReplies === 'all' && response);
      const entrySeat = group?.seat?.kind === 'entry' && group.seat.cursor === entry.cursor && firstHeader(key!);
      const statusSeat = statusRows.some(row => row.header);
      const batch = entry.item.type === 'message' ? steering.rows.get(entry.item.message.id) : undefined;
      const runPanels = invocationPanels(entry.turn_process, entry.item.type === 'message' ? entry.item.message.id : undefined, entry.tool_calls, entry.item.type === 'message' && entry.item.message.role === 'assistant' ? entry.item.message.content : []);
      const feedback = entry.item.type === 'message' ? requestFeedback?.messages.get(entry.item.message.id)
        : undefined;
      // An entry whose rows all render in an earlier step group keeps no seat of its own.
      if ((!body || stepped?.length === 0) && !statuses.length && !entrySeat && !feedback && !runPanels.length) return null;
      const seatHidden = (!body || stepped?.length === 0 || !!group && !processOpen && !keepBody) && !entrySeat && !statusSeat && !visibleStatus;
      const headerOnly = entrySeat && !processOpen && !keepBody && !feedback && !requestFeedback.attempts.has(key!) && !visibleStatus;
      const lastStatus = statusRows.filter(row => !row.hidden).at(-1);
      const trailingHeader = !runPanels.length && (lastStatus ? lastStatus.header && lastStatus.bodyHidden : headerOnly);
      const turnKey = key ?? (entry.turn_process ? attemptOwnerKey(entry.turn_process) : entry.completed_response ? attemptOwnerKey(entry.completed_response.origin) : undefined);
      const deferCollapse = !!key && key === deferredTurnKey && processOpen;
      const seatId = (entry.item.type === 'message' && retrySeat(entry.item.message.id)) || entryIdentity(entry);
      const seatContent = reply ?? (stepped ? pieces(entry, stepped, processOpen, undefined, deferCollapse) : body && (entry.item.type === 'message' && entry.item.message.role === 'assistant' ? messageSegments(entry.item.message, entry.item.message.content, toolsOf(entry), { actions: entry.item.message.aborted && <StoppedActions id={entry.item.message.id} blocks={entry.item.message.content} time={entry.turn_process?.ended_at}/> }) : audit(entry)));
      return <div className={`${chatCss.flowItem} ${chatCss.flow}`} hidden={seatHidden && !feedback && !runPanels.length} data-chat-group-part={response ? 'response' : undefined} data-chat-steering-batch={batch} data-chat-flow-kind={batch ? 'steering' : entry.item.type === 'message' && isUser(entry.item.message) ? 'user' : undefined} data-chat-trailing-process={trailingHeader || undefined} key={seatId} data-chat-anchor-key={entry.turn_process?.outcome==='completed' && entry.turn_process.control_cursor===entry.cursor ? turnAnchor(entry.turn_process) : undefined}><MessageSeat key="seat" id={seatId} turnOwner={entry.turn_process ? turnAnchor(entry.turn_process) : undefined} hidden={seatHidden && !feedback} owner={key} onReveal={key ? () => revealTurn(key) : undefined} reveal={entry.completed_response != null && entry.completed_response === latestResponse || entry === latestUser ? 'always' : 'hover'}
        prefix={<>
        {entrySeat && disclosure(key!)}
        {entry.completed_response && !process.groups.has(process.attempts.get(attemptOwnerKey(entry.completed_response.origin)) ?? '') && firstHeader(attemptOwnerKey(entry.completed_response.origin)) && <><TurnProcess id={attemptOwnerKey(entry.completed_response.origin)} open tools={entry.turn_process?.tool_call_count ?? 0} messages={entry.turn_process?.message_count ?? 0} durationMs={entry.completed_response.timing?.total_duration_ms ?? undefined}/>{requestFeedback?.attempts.get(attemptOwnerKey(entry.completed_response.origin))}</>}
        {feedback}
        </>} bodyHidden={!keepBody && !processOpen}
        inbound={inbound} message={body && !stepped && entry.item.type === 'message' && entry.item.message.role !== 'assistant' ? entry.item.message : undefined} reasoningHidden={keepBody && !processOpen}
        {...(entry.item.type === 'message' && userControls(entry.item.message))}
        tools={toolsOf(entry)}
        other={withTurnMentions(turnKey, seatContent)}
        suffix={<>{statusRows.map(({ status, owner, header, grouped, bodyHidden, hidden }) => {
          if (grouped) return header ? <div className={chatCss.flow} key={statusIdentity(status)}>{disclosure(owner!)}</div> : null;
          // Keep the native anchor, while sharing its exact completed Attempt's
          // disclosure. Never borrow the adjacent row's ownership for a status.
          return <div className={chatCss.flow} hidden={hidden} key={statusIdentity(status)}>{header && disclosure(owner!)}<div hidden={bodyHidden}><AgentStatusAnnotation status={status}/></div></div>;
        })}</>}/>{runPanels}</div>;
    }))}
    <BlockPages pages={blockPages.pages}/>
    {blockPages.errors.map(error => <p role="alert" key={error}>{error} <button type="button" onClick={blockPages.retry}>{tx('agent:message.retry-content')}</button></p>)}
    {!!currentContext.length && <details><summary>{tx('agent:agent-transcript.current-context')}</summary>{currentContext.map(message => <Message key={message.id} message={message} />)}</details>}
    {runningAttempt && requestFeedback?.attempts.get(attemptOwnerKey({conversation_id:snapshot.conversation_id,...runningAttempt}))}
    {workflowPanels(runs.filter(run => run.id.origin.type === 'scheduled'))}
    {!!workflows?.omitted_runs && <p>{tx('common:workflow.omitted-runs', { count: workflows.omitted_runs })}</p>}
    {snapshot.attempt && <LiveContinuation/>}
    {contextActivity}
    {holdingTail && <RunningStatus holding/>}
    {retrying && <RunningStatus/>}
    {runningAttempt && (pause ? <PausedStatus label={pause}/> : <RunningStatus key={attemptOwnerKey({conversation_id:snapshot.conversation_id,...runningAttempt})} startTime={startTime !== undefined && Number.isFinite(startTime) ? startTime : undefined}/>)}
  </div><div className={chatCss.turnSpacer} data-chat-turn-spacer="" aria-hidden="true"/></ToolDisclosureContext.Provider></McpToolsProvider>;
  return scope?.sessionId && !receiver && !scope.selected
    ? <PeerProvider client={scope.client} sessionId={scope.sessionId} conversationId={snapshot.conversation_id} inherited={inherited} addresses={addresses}>{content}</PeerProvider>
    : content;
}

function StoppedActions({ id, blocks, time }: { id?: string | null; blocks: readonly (UserContentBlock | AssistantContentBlock | InFlightBlock)[]; time?: string | null }) {
  const text = blocks.flatMap(block => block.type === 'text' || block.type === 'refusal' ? [block.text] : []);
  return <div className={turnTailCss.actions} data-clock="end">
    {text.length > 0 && <CopyMessage messageId={id} text={text.join('')} includeRefusals/>}
    <MessageTime time={time}/>
  </div>;
}

function BlockPages({ pages }: Pick<ReturnType<typeof useMessageBlocks>, 'pages'>) {
  return pages.map(page => <div key={page.key}>
    {page.originals.map((source, index) => <OriginalViewer key={index} source={source} owned={page.owned}/>)}
    {page.restart && <Button variant="ghost" onClick={page.restart}>↤</Button>}
    {page.next && <Button variant="ghost" onClick={page.next}>→</Button>}
  </div>);
}

function DescriptorContent({ descriptor, stopped, editor, actions }: { descriptor: RuntimeClientMessageDescriptor; stopped: boolean; editor?: ReactNode; actions?: ReactNode }) {
  const { source, read, presentation } = useContentSource(), tx = useTranslation();
  const receiver = useContext(AgentConversationContext);
  const aborted = descriptor.kind === 'aborted_assistant';
  const assistantLabel = tx(aborted ? 'agent:message.incomplete-response' : 'agent:message.assistant-response');
  const stoppedLabel = stopped ? tx('agent:turn-process.stopped') : undefined;
  const hasBlocks = descriptor.collections.some(frontier => frontier.domain.endsWith('.blocks'));
  const request = { locator: descriptor.locator, offset: 0, total: descriptor.block_count };
  const native = useMessageBlocks(hasBlocks ? [request] : []), blocks = hasBlocks ? native.blocks(request) : undefined;
  const bindings = descriptor.content.filter(binding => binding.content_ref.representation === 'utf8_text' && messageSource(binding.content_ref.source)?.component === 'payload');
  if (!source && !presentation?.owner || !hasBlocks && !bindings.length) return null;
  if (native.errors.length) return <p role="alert">{native.errors.join("\n")} <button type="button" onClick={native.retry}>{tx('agent:message.retry-content')}</button></p>;
  if (descriptor.role === 'user' && descriptor.source_label && descriptor.source_label !== 'human') {
    const parent = !!descriptor.agent_id && descriptor.agent_id === receiver?.parent_agent_id;
    const label = parent ? tx('inbound:parent') : descriptor.agent_id ? tx('common:subagents.message', { name: descriptor.agent_id }) : undefined;
    const content = <>
      {blocks ? <Content blocks={blocks} markdown/> : <SourceContent explicit bindings={bindings} owned={source?.owned ?? (() => false)} read={source ? read : undefined} presentationOwner={presentation?.owner}>
        {text => <><MarkdownText text={text}/>{parent && !hasBlocks && <CopyMessage text={text}/>}</>}
      </SourceContent>}
      <BlockPages pages={native.pages}/>
    </>;
    if (descriptor.peer) return <PeerMessage inbound={descriptor.inbound} peer={descriptor.peer} messageId={descriptor.identity}>{content}</PeerMessage>;
    const disclosure = <InboundDisclosure messageId={descriptor.identity} sender={descriptor.agent_id} source={descriptor.source_label} inbound={descriptor.inbound} label={label}>{content}</InboundDisclosure>;
    return parent ? <article aria-label={tx('common:subagents.parent-message')}>
      {disclosure}
      {source && hasBlocks && <CopyMessage text={current => originalMessageText(source, request, current)}/>}
    </article> : disclosure;
  }
  if (blocks) {
    const attachments = blocks.flatMap((block,index) => ['uploaded_file','image','file'].includes(block.type) ? [index] : []);
    return <>{descriptor.role === 'user' ? <UserMessage label={tx('agent:message.your-message')} actions={actions} attachments={attachments.length ? <Content blocks={blocks} include={attachments} messageAttachments/> : undefined}>{editor ?? <Content blocks={blocks} include={blocks.map((_,index)=>index).filter(index=>!attachments.includes(index))}/>}</UserMessage>
      : <AssistantMessage label={assistantLabel} stopped={stoppedLabel} actions={stopped && <StoppedActions id={descriptor.identity} blocks={blocks} time={descriptor.turn_process?.ended_at}/>}><Content messageId={descriptor.identity ?? undefined} blocks={blocks} include={aborted ? undefined : blocks.flatMap((block,index)=>block.type==='tool_call'?[]:[index])} aborted={aborted} markdown/></AssistantMessage>}<BlockPages pages={native.pages}/></>;
  }
  const content = <SourceContent explicit bindings={bindings} owned={source?.owned ?? (() => false)} read={source ? read : undefined} presentationOwner={presentation?.owner}>{text => descriptor.role === 'assistant' ? <><AssistantMarkdown text={text}/>{stopped && <StoppedActions blocks={[{ type: 'text', text }]} time={descriptor.turn_process?.ended_at}/>}</> : <MarkdownText text={text}/>}</SourceContent>;
  return descriptor.role === 'user' ? <UserMessage label={tx('agent:message.your-message')} actions={actions}>{editor ?? content}</UserMessage>
    : <AssistantMessage label={assistantLabel} stopped={stoppedLabel}>{content}</AssistantMessage>;
}
