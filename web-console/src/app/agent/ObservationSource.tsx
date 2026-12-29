import { createContext, useContext, useCallback, useRef, type ReactNode } from 'react';
import type { AttachmentTarget, CheckpointReadCut, ObservationReadCut, ContentRef, ContentBinding, MessageBlock, RuntimeClientTranscriptPage } from '../../../../protocol/app-server/v108';
import { messageSource, sameContentRef } from '../../../../protocol/app-server/content-identity';
import { committedFields } from '../../client/trace-fields';
import type { AppServerClient } from '../../client/app-server';

type Source = { collections?: import('../../../../protocol/app-server/v108').CollectionFrontier[]; client: AppServerClient; cut: () => CheckpointReadCut | undefined; owned: () => boolean; epoch?: number; historyFrozen?: boolean; content?: ContentBinding[]; messages?: MessageBlock[]; transcript?: RuntimeClientTranscriptPage; history?: RuntimeClientTranscriptPage } & (
  { target: AttachmentTarget; agentId?: string; nodeId?: string | null } | { sessionId: string; nodeId?: string | null; historyCut?: ObservationReadCut }
);
export function observationSourceIdentity(source?: Source) {
  const cut = source?.cut();
  return source && ('target' in source ? [source.target, source.nodeId, source.agentId, source.agentId ? cut?.conversation_id : undefined, source.agentId ? cut?.activation_id : undefined, source.epoch] : [source.sessionId, source.nodeId, source.epoch]);
}
export function committedSource(source: Source, history?: ObservationReadCut, selected = source.cut()) {
  const request = source.client.request.bind(source.client);
  const entry = 'historyCut' in source ? source.historyCut : history;
  const agent = 'target' in source && source.agentId;
  if (agent && (!selected?.activation_id || entry && entry.read.conversation_id !== selected.conversation_id)) {
    throw Error('Original child history owner is unavailable.');
  }
  const cut: CheckpointReadCut | undefined = entry ? {
    conversation_id: entry.read.conversation_id, activation_id: agent ? selected?.activation_id : null,
    revision: '0', through: entry.read.journal, source_cut: entry, domain_revisions: {}, collection_cuts: {},
  } : selected;
  if (!cut || !source.owned() || 'target' in source && !agent && cut.conversation_id !== source.target.conversation_id) {
    throw Error('Original observation source is unavailable.');
  }
  const owner = 'target' in source
    ? source.agentId
      ? { target: source.target, agent_id: source.agentId, activation_id: cut.activation_id! }
      : { session_id: source.target.session_id, node_id: source.nodeId ?? null, entry }
    : { session_id: source.sessionId, node_id: source.nodeId ?? null, entry };
  return { cut, reader: committedFields(request, owner, cut.conversation_id, source.owned) };
}
const JournalSource = createContext<Source | undefined>(undefined);
type Presentation = Pick<Source, 'content' | 'messages' | 'transcript' | 'history'> & { owner?: symbol };
const JournalPresentation = createContext<Presentation | undefined>(undefined);
/** Existing exact attachment/Child observation scope for selected native fields. */
export function useObservationSource() { return useContext(JournalSource); }
export function JournalSourceProvider({ source, content, messages, transcript, history, historical, presentationOwner, children }: { historical?: boolean; source?: Source; content?: ContentBinding[]; messages?: MessageBlock[]; transcript?: RuntimeClientTranscriptPage; history?: RuntimeClientTranscriptPage; presentationOwner?: symbol; children: ReactNode }) {
  return <JournalPresentation value={{ owner: presentationOwner, content, messages, transcript, history }}><JournalSource value={source && { ...source, content, messages, transcript, history, historyFrozen: historical ?? source.historyFrozen }}>{children}</JournalSource></JournalPresentation>;
}

/** Selected content keeps the original live or historical authority across all chunks. */
export function useContentSource() {
  const source = useObservationSource(), latest = useRef(source); latest.current = source;
  const presentation = useContext(JournalPresentation);
  const identity = JSON.stringify([observationSourceIdentity(source), source && 'historyCut' in source ? source.historyCut ?? source.cut() : undefined]);
  const read = useCallback(async (content_ref: ContentRef, offset: number, current: () => boolean) => {
    const captured = latest.current;
    if (!captured || !captured.owned()) throw Error('Content source is unavailable.');
    if ('target' in captured && content_ref.source.type === 'live_publication_prefix') {
      return captured.client.reads.readContent(captured.target, captured.agentId, content_ref, offset, current);
    }
    const history = captured.historyFrozen && captured.history?.content?.some(binding => sameContentRef(binding.content_ref, content_ref))
      ? captured.history.source_cut : undefined;
    const { cut, reader } = committedSource(captured, history ?? undefined);
    return reader.content(cut, content_ref, offset, current);
  }, [identity, source?.client]);
  return { source, read, presentation };
}

export function messageContentBinding(source: Pick<Presentation, 'content' | 'messages' | 'transcript' | 'history'> | undefined, id: string, index: number) {
  return source?.content?.find(binding => {
    if (binding.content_ref.representation !== 'utf8_text') return false;
    const reference = messageSource(binding.content_ref.source);
    if (reference?.component !== 'payload' || reference.block_index !== index) return false;
    if ('message_id' in reference) return reference.message_id === id;
    if (reference.type === 'canonical_message_block' && reference.locator.type === 'by_message_id') return reference.locator.message_id === id;
    const path = binding.path;
    if (path[0] === 'messages') return source.messages?.[Number(path[1])]?.id === id;
    const page = source.history?.content?.includes(binding) ? source.history : source.transcript;
    const entryIndex = path.indexOf('entries'), entry = entryIndex >= 0 ? page?.entries?.[Number(path[entryIndex + 1])] : undefined;
    return entry?.item.type === 'message' && entry.item.message.id === id;
  });
}
