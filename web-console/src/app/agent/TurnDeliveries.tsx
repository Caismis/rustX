import { useEffect, useRef, useState } from 'react';
import type { ViewSources, RuntimeClientDeliveryHead } from '../../../../protocol/app-server/v108';
import { deliveryHead, deliveryItemKey, deliveryPage, readDeliveryMetadata } from '../../../../protocol/app-server/delivery-observation';
import { canActivateHistory } from '../../bindings/projection';
import { latestTurnDeliveries, type DeliveryBatch } from '../../bindings/present';
import { committedSource, observationSourceIdentity, useObservationSource } from './ObservationSource';
import { DeliveryCards } from '../components/Artifact';
import { Button } from '@/components/ui/button';
import { useTranslation } from '../../locale/react';
import { useReadSnapshot } from '../useReadSnapshot';

export function TurnDeliveries({ batches, conversationId }: { batches: readonly DeliveryBatch[]; conversationId: string }) {
  try { for (const batch of batches) if (batch.head) deliveryHead(batch.head); }
  catch (error) { return <p role="alert">{String(error).slice(0, 512)}</p>; }
  return <NativeTurnDeliveries batches={batches} conversationId={conversationId}/>;
}
type LoadedBatch = { position: string; messageIdentity?: string | null } & ({ deliveries: NonNullable<DeliveryBatch['deliveries']>; head?: never }
  | { head: Omit<RuntimeClientDeliveryHead, 'items'> & { items: RuntimeClientDeliveryHead['items'][number][] }; deliveries?: never });
function NativeTurnDeliveries({ batches, conversationId }: { batches: readonly DeliveryBatch[]; conversationId: string }) {
  const source = useObservationSource(), tx = useTranslation();
  const history = source && 'historyCut' in source ? source.historyCut : source?.historyFrozen ? source.history?.source_cut ?? undefined : undefined;
  const identity = JSON.stringify([observationSourceIdentity(source), history, batches, conversationId]);
  const currentIdentity = useRef(identity); currentIdentity.current = identity;
  const generation = useRef(0), active = !!source?.owned();
  const [state, setState] = useState<{ identity: string; batches: LoadedBatch[]; cut?: ViewSources; pending?: boolean; error?: string }>();
  useEffect(() => {
    setState(previous => previous?.identity === identity && previous.pending ? { ...previous, pending: false } : previous);
    return () => { generation.current++; };
  }, [identity, source?.client, active]);
  const loaded = state?.identity === identity ? state : undefined, shown: readonly LoadedBatch[] = loaded?.batches ?? batches;
  const sourceCid = source && 'target' in source ? source.cut()?.conversation_id : source && 'historyCut' in source ? source.historyCut?.read.conversation_id : source?.cut()?.conversation_id;
  const page = async (head: RuntimeClientDeliveryHead, offset: number, cut: ViewSources | undefined, current: () => boolean) => {
    if (!source) throw new Error('Native delivery source is unavailable.');
    const { reader, cut: selected } = committedSource(source, history, cut);
    const page = await reader.page(selected, head.domain, offset, current, 8);
    if (page.read_cut.conversation_id !== sourceCid) throw new Error('Native delivery source cut changed.');
    return { head: deliveryPage(head, page, page.read_cut, offset), cut: page.read_cut };
  };
  const continuation = shown.find(batch => batch.head?.next_offset != null);
  const next = async () => {
    const token = ++generation.current, current = () => token === generation.current && currentIdentity.current === identity && !!source?.owned();
    if (!current() || !continuation?.head || continuation.head.next_offset == null) return;
    setState({ identity, batches: [...shown], cut: loaded?.cut, pending: true });
    try {
      const original = batches.find(batch => batch.position === continuation.position)!.head!;
      const result = await page(original, continuation.head.next_offset, loaded?.cut ?? source?.cut(), current);
      if (current()) setState({ identity, cut: result.cut, batches: shown.map(batch => batch !== continuation ? batch
        : { position: batch.position, messageIdentity: batch.messageIdentity, head: { ...result.head, items: [...continuation.head!.items, ...result.head.items] } }) });
    } catch (error) { if (current()) setState({ identity, batches: [...shown], cut: loaded?.cut, error: String(error).slice(0, 512) }); }
  };
  const missing = shown.flatMap(batch => batch.head?.items.filter(item => item.file == null) ?? []);
  type File = Awaited<ReturnType<typeof readDeliveryMetadata>>;
  const metadata = useReadSnapshot<{ files: Map<string, File>; pending?: boolean; error?: string }>((signal, publish, previous) => {
    if (!source) return;
    const current = () => !signal.aborted && source.owned();
    const files = new Map(previous?.files);
    publish({ files: new Map(files), pending: true });
    void (async () => {
      const cut = loaded?.cut ?? (history ? (await page(batches.find(batch => batch.head)!.head!, 0, undefined, current)).cut : source.cut());
      if (!cut) throw Error('Native delivery source cut is unavailable.');
      const { reader } = committedSource(source, history, cut);
      for (const item of missing) {
        const key = deliveryItemKey(item);
        if (files.has(key)) continue;
        const file = await readDeliveryMetadata(item, cut, offset =>
          reader.value(cut, { domain: item.metadata_domain, item_offset: 0, path: [] }, offset, current), current);
        if (!current()) return;
        files.set(key, file);
      }
      publish({ files });
    })().catch(error => { if (current()) publish({ files, error: String(error).slice(0, 512) }); });
  }, [identity, source?.client], active && missing.length > 0, JSON.stringify(missing));
  const deliveries = !metadata ? shown : shown.map(batch => !batch.head ? batch : {
    ...batch, head: { ...batch.head, items: batch.head.items.map(item => {
      const file = metadata.files.get(deliveryItemKey(item));
      return file ? { ...item, file, metadata_deferred: false } : item;
    }) },
  });
  const error = loaded?.error ?? metadata?.error;
  return <section data-turn-deliveries>
    <DeliveryCards conversationId={sourceCid ?? conversationId} owned={source?.owned}
      pendingAttachment={!!source && !('target' in source) && !canActivateHistory(source.client.getSnapshot().views[source.sessionId])} deliveries={latestTurnDeliveries(deliveries)}/>
    {continuation && <Button variant="ghost" disabled={loaded?.pending || metadata?.pending || !active} onClick={() => void next()}>{tx('common:activity.show-more')}</Button>}
    {error && <p role="alert">{error}</p>}
  </section>;
}
