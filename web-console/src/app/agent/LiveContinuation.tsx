import { useRef, useState } from 'react';
import { Button } from '@/components/ui/button';
import { ContentCache } from '../../../../protocol/app-server/content-cache';
import { checkpointReadCutKey } from '../../../../protocol/app-server/content-identity';
import { liveContinuations, liveDomains, liveItemLabel, validateLivePage } from '../../../../protocol/app-server/live-continuation';
import type { CheckpointPage, CheckpointReadCut, CollectionFrontier, ContentBinding } from '../../../../protocol/app-server/v101';
import { useTranslation } from '../../locale/react';
import { observationSourceIdentity, useObservationSource } from './ObservationSource';

type Attached = Extract<ReturnType<typeof useObservationSource>, { target: unknown }>;

export function LiveContinuation() {
  const source = useObservationSource(), cut = source?.cut();
  if (!source || !('target' in source) || !cut || source.historyFrozen) return null;
  const frontiers = liveContinuations(source.collections ?? []);
  if (!frontiers.length) return null;
  return <LivePage key={JSON.stringify([observationSourceIdentity(source), checkpointReadCutKey(cut), frontiers])}
    source={source} cut={cut} frontiers={frontiers}/>;
}

function LivePage({ source, cut, frontiers }: { source: Attached; cut: CheckpointReadCut; frontiers: CollectionFrontier[] }) {
  const tx = useTranslation();
  const [page, setPage] = useState<CheckpointPage>();
  const [body, setBody] = useState<{ binding: ContentBinding; text: string; next?: number; decoder: TextDecoder }>();
  const [busy, setBusy] = useState(false), [failed, setFailed] = useState(false);
  const operation = useRef<object | undefined>(undefined);
  const panel = useRef<HTMLDivElement>(null);
  async function load(selection: CollectionFrontier | ContentBinding) {
    const token = operation.current = {};
    const current = () => panel.current !== null && operation.current === token && source.owned() && source.cut() === cut;
    setBusy(true);
    setFailed(false);
    try {
      if (!current()) throw Error();
      if ('content_ref' in selection) {
        const binding = selection;
        const prior = body?.binding === binding && body.next != null ? body : undefined;
        const cache = new ContentCache((ref, offset) => source.client.reads.readContent(source.target, source.agentId, ref, offset, current));
        const range = await cache.read(binding.content_ref, prior?.next ?? 0, current);
        if (!current()) return;
        const decoder = prior?.decoder ?? new TextDecoder();
        setBody({ binding, decoder, next: range.next, text: decoder.decode(range.bytes, { stream: range.next != null }) });
      } else {
        const frontier = selection;
        const offset = Number((page?.domain === frontier.domain ? page.next_offset : null) ?? frontier.next_offset);
        const result = await source.client.request({ method: 'conversation/checkpointPage', params: {
          target: source.target, agent_id: source.agentId ?? null, cut, domain: frontier.domain, offset, limit: 32,
        } }, 'checkpoint_page', undefined, current);
        if (!current()) return;
        validateLivePage(result.page, cut, frontier, offset);
        setPage(result.page);
        setBody(undefined);
      }
    } catch {
      if (current()) setFailed(true);
    } finally {
      if (operation.current === token) setBusy(false);
    }
  }
  return <div ref={panel}>
    {frontiers.map(row => {
      const label = row.domain === liveDomains.blocks ? tx('agent:agent-transcript.live-blocks') : tx('agent:agent-transcript.foreground-calls');
      const active = page?.domain === row.domain;
      return <Button key={row.domain} variant="ghost" disabled={busy} aria-expanded={active}
        onClick={() => active && page.next_offset == null ? setPage(undefined) : load(row)}>
        {label} · {row.loaded} / {row.total} {active && page.next_offset == null ? '↑' : `→ ${active ? page.next_offset : row.next_offset}`}
      </Button>;
    })}
    {failed && <span role="alert">{tx('agent:agent-transcript.live-failed')}</span>}
    {page?.items.map(item => <div key={item.identity}>
      <strong>{item.offset} · {liveItemLabel(item)}</strong>
      {item.content.map((binding, index) => <div key={index}>
        <Button variant="ghost" disabled={busy} onClick={() => load(binding)}>{binding.path.join('.')} · {binding.content_ref.representation} → {body?.binding === binding ? body.next ?? 0 : 0}</Button>
        {body?.binding === binding && <pre>{body.text}</pre>}
      </div>)}
    </div>)}
  </div>;
}
