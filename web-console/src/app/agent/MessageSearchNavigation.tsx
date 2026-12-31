import { createContext, useContext, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import type { MessageSearchHit, RuntimeClientTranscriptPage } from '../../../../protocol/app-server/v108';
import type { AppServerClient } from '../../client/app-server';
import type { SessionView } from '../../client/contracts';
import { Button } from '@/components/ui/button';
import { useTranslation } from '../../locale/react';
import type { ChatViewport } from '../../presentation/layout/ChatViewport';
import { DialogSurface } from '../../presentation/primitives/DialogSurface';
import { AgentTranscript } from './AgentTranscript';
import { JournalSourceProvider } from './ObservationSource';

interface Destination {
  hit: MessageSearchHit;
  current(): boolean;
  unavailable(): void;
}
export const SearchDestination = createContext<Destination | undefined>(undefined);

type Reading = { destination: Destination } & (
  | { type: 'pending' | 'loading' | 'live' | 'unavailable' }
  | { type: 'preview'; page: RuntimeClientTranscriptPage }
);

function anchor(hit: MessageSearchHit) {
  return hit.tool_occurrence == null ? 'message:' + hit.anchor_message_id
    : JSON.stringify(['tool', hit.anchor_message_id, hit.tool_occurrence]);
}

export function useMessageSearchNavigation(client: AppServerClient, selected: string | undefined, revision: number, pending?: string) {
  const [reading, setReading] = useState<Reading>();
  const owner = useRef<Destination>(undefined);
  const location = useRef({ selected, revision, pending });
  location.current = { selected, revision, pending };
  const close = () => { owner.current = undefined; setReading(undefined); };
  useLayoutEffect(() => {
    const unsubscribe = client.subscribeSessionDeletion(id => {
      if (owner.current?.hit.session_id === id) {
        owner.current = undefined;
        setReading(undefined);
      }
    });
    return () => { unsubscribe(); owner.current = undefined; };
  }, [client]);

  async function navigate(hit: MessageSearchHit, open: (id: string) => void) {
    const id = hit.session_id;
    const { generation, authorityRevision, endpoint, views } = client.getSnapshot();
    const existed = !!views[id], node = views[id]?.nodeId, ownership = views[id]?.summary?.ownership_generation;
    let openedRevision: number | undefined;
    let live = false;
    const destination: Destination = {
      hit: { ...hit },
      current() {
        const state = client.getSnapshot(), view = state.views[id];
        const locationNow = location.current;
        if (live && openedRevision == null && (locationNow.selected === id || locationNow.pending === id)) openedRevision = locationNow.revision;
        return owner.current === destination && state.generation === generation && state.connection === 'connected'
          && state.authorityRevision === authorityRevision && state.endpoint === endpoint
          && !view?.deleting && (!existed || !!view)
          && (live ? openedRevision === locationNow.revision && (locationNow.selected === id || locationNow.pending === id)
            : locationNow.revision === revision
            && node === view?.nodeId && ownership === view?.summary?.ownership_generation);
      },
      unavailable() {
        if (destination.current()) setReading({ destination, type: 'unavailable' });
      },
    };
    owner.current = destination;
    setReading({ destination, type: 'pending' });
    try {
      const result = await client.searchDestination(hit, destination.current, () => setReading({ destination, type: 'loading' }));
      if (!destination.current()) return;
      if (!result) return destination.unavailable();
      if (result.type === 'live') {
        live = true;
        open(id);
      }
      setReading({ destination, ...result });
    } catch { destination.unavailable(); }
  }

  const tx = useTranslation();
  const valid = !!reading && reading.destination.current();
  if (reading && !valid) close();
  const live = valid && reading.type === 'live' ? reading.destination : undefined;
  const preview = valid && (reading.type === 'preview' || reading.type === 'loading' || reading.type === 'unavailable') &&
    <DialogSurface open title={tx('agent:search.preview')} onClose={close}
      overlayClassName="fixed inset-0 z-[1250] flex items-center justify-center p-4 bg-black/45"
      className="flex max-h-[90dvh] w-full max-w-3xl flex-col overflow-hidden rounded-xl border bg-background shadow-lg">
      <header className="flex items-center justify-between gap-4 border-b p-4">
        <h2 className="truncate text-base font-semibold">{tx('agent:search.preview')} · {reading.destination.hit.title}</h2>
        <Button variant="outline" onClick={close}>{tx('agent:search.close')}</Button>
      </header>
      {reading.type === 'loading' ? <p role="status" className="p-4">{tx('common:activity.loading')}</p>
        : reading.type !== 'preview' ? <p role="alert" className="p-4">{tx('agent:search.unavailable')}</p>
        : <SearchPreview client={client} destination={reading.destination} page={reading.page}/>}
    </DialogSurface>;
  function cancelPending() {
    if (reading?.type === 'pending') close();
  }
  return { navigate, live, preview, cancelPending };
}

function SearchPreview({ client, destination, page }: { client: AppServerClient; destination: Destination; page: RuntimeClientTranscriptPage }) {
  const { hit, current } = destination;
  const container = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const row = Array.from(container.current?.querySelectorAll<HTMLElement>('[data-chat-anchor-key]') ?? [])
      .find(node => node.dataset.chatAnchorKey === anchor(hit));
    if (!current()) return;
    if (!row) return destination.unavailable();
    const pane = container.current!;
    pane.scrollTop += row.getBoundingClientRect().top - pane.getBoundingClientRect().top - pane.clientHeight / 3;
    row.classList.add('bg-accent');
  }, [destination, hit, current]);
  return <div ref={container} className="min-h-0 overflow-y-auto p-4">
    <JournalSourceProvider historical content={page.content} transcript={page} history={page}
      source={{ client, sessionId: hit.session_id, nodeId: hit.node_id, historyCut: page.source_cut ?? undefined, cut: () => undefined, owned: current }}>
      <AgentTranscript searchHit={hit} historicalDisabled liveAttempt={false}
        snapshot={{ conversation_id: hit.conversation_id, transcript: page, messages: [], statuses: [], attempt: null }}/>
    </JournalSourceProvider>
  </div>;
}

export function useSearchLanding(client: AppServerClient, id: string | undefined, viewport: RefObject<ChatViewport | null>,
  target: SessionView['target'], ready: boolean) {
  const destination = useContext(SearchDestination);
  const visited = useRef<Destination>(undefined);
  const [landing, setLanding] = useState<{ destination: Destination; commit(): void }>();
  useLayoutEffect(() => {
    if (!destination || visited.current === destination || !id || id !== destination.hit.session_id || !ready) return;
    const { hit } = destination;
    const matches = () => {
      const view = client.getSnapshot().views[id];
      return view?.nodeId === hit.node_id && view.target === target
        && (target?.conversation_id ?? view.preview?.conversationId) === hit.conversation_id;
    };
    if (!matches()) return destination.unavailable();
    const intent = viewport.current?.beginNavigation();
    if (!intent) return;
    let mounted = true;
    const current = () => mounted && destination.current() && matches();
    const work = client.navigateMessage(id, hit.anchor_message_id, () => current() && intent.current());
    const revision = client.getSnapshot().views[id]?.turnNavigation?.intent;
    const ownsReading = () => current() && client.getSnapshot().views[id]?.turnNavigation?.intent === revision;
    void work.then(found => {
      if (!ownsReading() || !intent.current()) return;
      visited.current = destination;
      if (!found) return destination.unavailable();
      setLanding({ destination, commit: () => intent.commit(anchor(hit), ownsReading, destination.unavailable) });
    });
    return () => { mounted = false; };
  }, [client, destination, id, ready, target, viewport]);
  useLayoutEffect(() => { if (landing?.destination === destination) landing?.commit(); }, [landing, destination]);
  return landing?.destination === destination ? destination?.hit : undefined;
}
