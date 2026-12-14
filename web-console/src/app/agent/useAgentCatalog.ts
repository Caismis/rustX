import { useEffect, useRef, useState } from 'react';
import { checkpointReadCutKey } from '../../../../protocol/app-server/content-identity';
import { domainItems } from '../../../../protocol/app-server/domain-observation';
import type { RuntimeClientAgent } from '../../../../protocol/app-server/v91';
import type { AppServerClient } from '../../client/app-server';
import { useClientSelector } from '../../client/selectors';

interface CatalogPage {
  offset: number;
  agents: RuntimeClientAgent[];
  next?: number;
}

/** The checkpoint owns the first window. Retain at most one continuation. */
export function useAgentCatalog(client: AppServerClient, sessionId: string | undefined, owner: string, head: RuntimeClientAgent[]) {
  const collection = useClientSelector(client, state => sessionId ? state.views[sessionId]?.checkpoint?.read_cut.collection_cuts.agents : undefined);
  const total = collection?.total ?? 0;
  const key = JSON.stringify([owner, collection?.generation, total]);
  const [read, setRead] = useState<{ key: string; page: CatalogPage; status: 'ready' | 'loading' | 'failed' }>();
  const active = read?.key === key ? read : undefined;
  if (read && !active) setRead(undefined);
  const request = useRef<AbortController | undefined>(undefined);
  useEffect(() => () => request.current?.abort(), [key]);
  if (!sessionId || total <= head.length) return;
  const page = active?.page ?? { offset: 0, agents: head, next: head.length };
  const load = async (offset: number) => {
    if (active?.status === 'loading') return;
    if (offset === 0 && head.length) { setRead(undefined); return; }
    const view = client.getSnapshot().views[sessionId];
    const cut = view?.checkpoint?.read_cut, admission = view?.attachmentObservation;
    if (!cut || !admission) return;
    const controller = new AbortController();
    request.current?.abort();
    request.current = controller;
    const current = () => !controller.signal.aborted && client.isAttachmentObservationCurrent(sessionId, admission)
      && client.getSnapshot().views[sessionId]?.checkpoint?.read_cut.collection_cuts.agents?.generation === collection?.generation;
    if (!current()) return;
    setRead({ key, page, status: 'loading' });
    try {
      const target = admission.target;
      const { page: result } = await client.request({ method: 'conversation/checkpointPage', params: { target, agent_id: null, domain: 'agents', cut, offset, limit: 32 } }, 'checkpoint_page', undefined, current, controller.signal);
      const end = offset + result.items.length;
      if (result.domain !== 'agents' || checkpointReadCutKey(result.read_cut) !== checkpointReadCutKey(cut)
        || result.total !== String(total) || !result.items.length || end > total
        || result.items.some((item, index) => item.offset !== String(offset + index))
        || (end < total ? result.next_offset !== String(end) : result.next_offset != null)) throw Error('Invalid agent page');
      const agents = await domainItems<RuntimeClientAgent>(result, client.reads.domainReader(target, current));
      if (agents.some((agent, index) => !agent.agent_id || agent.agent_id !== result.items[index]?.identity)) throw Error('Invalid agent identity');
      if (current()) setRead({ key, page: { agents, offset, next: end < total ? end : undefined }, status: 'ready' });
    } catch {
      if (current()) setRead({ key, page, status: 'failed' });
    }
  };
  return { ...page, total, status: active?.status, load };
}
