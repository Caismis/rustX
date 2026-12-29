import { createContext, useContext, useRef, useState, type ReactNode } from 'react';
import { randomUuid } from '../../../../protocol/app-server/random';
import type { PeerStatus, RuntimeClientPeer } from '../../../../protocol/app-server/v107';
import { actionError } from '../../bindings/action-error';
import type { AppServerClient } from '../../client/app-server';
import { isOutcomeUncertain } from '../../client/errors';
import { useClientSelector } from '../../client/selectors';
import { Button } from '../../components/ui/button';
import { Switch } from '../../components/ui/switch';
import { Textarea } from '../../components/ui/textarea';
import { useTranslation } from '../../locale/react';
import { Modal } from '../../presentation/primitives/Modal';
import { usePeerReply } from './peer-replies';
import { useReadSnapshot } from '../useReadSnapshot';

export const PeerNavigation = createContext<((id: string, conversationId: string) => void) | undefined>(undefined);
type Owner = { client: AppServerClient; sessionId: string };

export function PeerId({ value }: { value: string }) {
  return <code title={value} aria-label={value}>{value.length > 20 ? value.slice(0, 12) + '…' + value.slice(-6) : value}</code>;
}

function usePeerStatus({ client, sessionId }: Owner, targets?: readonly string[]) {
  const tx = useTranslation();
  const [revision, setRevision] = useState(0);
  const owner = useClientSelector(client, state => JSON.stringify([state.generation, state.connection, state.views[sessionId]?.nodeId]));
  const addresses = [...new Set(targets)].sort();
  const read = (addresses: string[], signal?: AbortSignal) => client.request({
    method: 'peer/status', params: { session_id: sessionId, addresses },
  }, 'peer_status', undefined, () => !signal?.aborted, signal);
  const snapshot = useReadSnapshot<{
    status?: PeerStatus | null; error?: string; signal: AbortSignal; revision: number;
    accept?: (status: PeerStatus) => void;
  }>((signal, publish) => {
    async function load() {
      const { status } = await read(addresses.slice(0, 50), signal);
      if (!status) return null;
      const peers = [...status.peers];
      for (let offset = 50; offset < addresses.length && !signal.aborted; offset += 50) {
        const next = await read(addresses.slice(offset, offset + 50), signal);
        if (next.status?.address !== status.address) return null;
        peers.push(...next.status.peers);
      }
      return { ...status, peers };
    }
    function accept(status: PeerStatus | null) {
      publish({ status, signal, revision, accept });
    }
    void load().then(accept, cause => publish({ error: actionError(cause), signal, revision }));
  }, [client, sessionId, owner, JSON.stringify(targets)], !targets || addresses.length > 0, revision);
  const refresh = () => setRevision(value => value + 1);
  const feedback = !snapshot ? <span role="status">{tx('common:activity.loading')}</span>
    : !snapshot.status && <div role="status">{snapshot.error ?? tx('inbound:unavailable')}
      <Button variant="ghost" size="sm" onClick={refresh}>{tx('inbound:check')}</Button></div>;
  return { ...snapshot, refreshing: snapshot?.revision !== revision, feedback, refresh, read };
}

type TranscriptOwner = Owner & { conversationId: string; inherited: ReadonlySet<string> };
const PeerConversation = createContext<(TranscriptOwner & ReturnType<typeof usePeerStatus>) | undefined>(undefined);

export function PeerProvider({ children, addresses, ...owner }: TranscriptOwner & { addresses: readonly string[]; children: ReactNode }) {
  const access = usePeerStatus(owner, addresses);
  return <PeerConversation value={{ ...owner, ...access }}>{children}</PeerConversation>;
}

export function PeerDetails({ onClose, finalFocus, ...owner }: Owner & { onClose: () => void; finalFocus?: () => HTMLElement | false }) {
  const tx = useTranslation();
  const { status, accept, feedback, refresh, refreshing } = usePeerStatus(owner);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');
  async function update(replies_only: boolean) {
    if (!status || !accept || pending || refreshing) return;
    setPending(true);
    setError('');
    try {
      const response = await owner.client.request({ method: 'peer/setInbox', params: {
        session_id: owner.sessionId, address: status.address, replies_only,
      } }, 'peer_inbox');
      accept(response.status);
    } catch (cause) {
      setError(actionError(cause));
      refresh();
    } finally { setPending(false); }
  }
  return <Modal open onClose={onClose} finalFocus={finalFocus} title={tx('inbound:details')} closeLabel={tx('common:aria.close')}>
    {feedback}
    {status && <div className="flex flex-col gap-3">
      <p>{tx('inbound:scope')}</p>
      <label className="flex items-center justify-between gap-3 font-medium">{tx('inbound:restricted')}
        <Switch checked={status.replies_only} readOnly={pending || refreshing} aria-disabled={pending || refreshing} onCheckedChange={update}/>
      </label>
      <p className="text-muted-foreground">{tx('inbound:limit')}</p>
    </div>}
    {pending && <p role="status">{tx('common:activity.loading')}</p>}
    {error && <p role="alert">{error}</p>}
  </Modal>;
}

export function PeerActions({ peer, messageId }: { peer: RuntimeClientPeer; messageId?: string | null }) {
  const scope = useContext(PeerConversation);
  if (!scope || !messageId || scope.inherited.has(messageId)) return null;
  const key = JSON.stringify([scope.client.getSnapshot().authorityId, scope.sessionId, scope.conversationId, peer.session_id, messageId]);
  return <Contact key={key} identity={key} peer={peer} owner={scope}/>;
}

function Contact({ identity, peer, owner }: { identity: string; peer: RuntimeClientPeer; owner: TranscriptOwner & ReturnType<typeof usePeerStatus> }) {
  const tx = useTranslation();
  const navigate = useContext(PeerNavigation);
  const target = peer.session_id;
  const { status, signal, feedback, refresh, read, conversationId } = owner;
  const access = status?.conversation_id === conversationId ? status.peers.find(row => row.session_id === target) : undefined;
  const trigger = useRef<HTMLButtonElement>(null);
  const confirmation = useRef<HTMLSpanElement>(null);
  const delivery = usePeerReply(owner.client, identity);
  const result = delivery.value;
  const previous = result && result.state !== 'sent' ? result : undefined;
  const uncertain = result?.state === 'uncertain';
  const receipt = result?.state === 'sent' ? result.receipt : undefined;
  const [draft, setDraft] = useState<{address: string; message: string}>();
  const [opening, setOpening] = useState(false);
  const [openError, setOpenError] = useState('');
  const pending = opening || result?.state === 'sending';
  const error = uncertain ? tx('inbound:uncertain') : result?.state === 'failed' ? result.error : openError;
  const canSend = !owner.refreshing && access && draft && draft.address === status?.address;
  async function openSource() {
    setOpenError('');
    setOpening(true);
    try {
      const current = (await read([target], signal)).status;
      if (signal?.aborted) return;
      const source = current?.peers.find(row => row.session_id === target);
      if (current?.address === status?.address && source?.may === 'start' && source.source_session_id && source.source_conversation_id) {
        navigate?.(source.source_session_id, source.source_conversation_id);
      } else refresh();
    } catch (cause) { setOpenError(actionError(cause)); }
    finally { setOpening(false); }
  }
  async function send() {
    if (!canSend || !draft.message.trim() || pending || uncertain || delivery.get() !== result) return;
    setOpenError('');
    const requestId = randomUuid();
    delivery.publish({ state: 'sending', requestId, ...draft });
    try {
      const { receipt } = await owner.client.request({ method: 'peer/reply', params: {
        session_id: owner.sessionId, address: draft.address, target_address: target, message: draft.message, request_id: requestId,
      } }, 'peer_reply');
      delivery.publish({ state: 'sent', receipt });
      setDraft(undefined);
    } catch (cause) {
      delivery.publish(isOutcomeUncertain(cause) ? { state: 'uncertain', requestId, ...draft }
        : { state: 'failed', ...draft, error: actionError(cause) });
    } finally { refresh(); }
  }
  return <div className="flex flex-wrap items-center gap-2">
    {feedback}
    {access && status && !uncertain && !(owner.refreshing && receipt && access.may === 'reply') &&
      <Button ref={trigger} size="sm" variant="outline" disabled={pending}
      onClick={() => setDraft({ address: status.address, message: previous?.address === status.address ? previous.message : '' })}>
      {tx(result?.state === 'sending' ? 'inbound:sending' : 'inbound:reply')}</Button>}
    {navigate && access?.may === 'start' && access.source_session_id && access.source_conversation_id &&
      <Button size="sm" variant="ghost" disabled={pending} onClick={openSource}>{tx('inbound:open')}</Button>}
    {receipt && <span ref={confirmation} tabIndex={-1} className="wrap-anywhere" role="status">{tx(`inbound:${receipt.delivery}`)} · {receipt.message_id}</span>}
    {error && !draft && <span role="alert">{error}</span>}
    {uncertain && !draft && <Button ref={trigger} size="sm" variant="ghost" onClick={() => setDraft({ address: result.address, message: result.message })}>{tx('inbound:draft')}</Button>}
    <Modal open={!!draft} finalFocus={() => trigger.current ?? confirmation.current ?? false} title={tx('inbound:replyTo', { name: peer.name })} closeLabel={tx('common:aria.close')} onClose={() => setDraft(undefined)}
      footer={<Button disabled={!canSend || !draft.message.trim() || pending || uncertain} onClick={send}>{tx(pending ? 'inbound:sending' : 'inbound:send')}</Button>}>
      {!canSend && !error && <p role="alert">{tx('inbound:unavailable')}</p>}
      {draft && <Textarea data-modal-autofocus="" aria-label={tx('inbound:reply')} value={draft.message} readOnly={pending || uncertain}
        onChange={event => setDraft({ address: draft.address, message: event.target.value })}/>}
      {error && <p role="alert">{error}</p>}
    </Modal>
  </div>;
}
