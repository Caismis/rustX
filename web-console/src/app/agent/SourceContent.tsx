import { Fragment, useMemo, useRef, useState, type ReactNode } from 'react';
import { useReadSnapshot } from '../useReadSnapshot';
import type { AttachmentTarget, ContentBinding, ContentChunk, ContentRef } from '../../../../protocol/app-server/v110';
import { ContentCache } from '../../../../protocol/app-server/content-cache';
import { extendsLiveText, isLiveText, LiveText } from '../../../../protocol/app-server/live-text';
import { contentRefKey, contentSourceKey } from '../../../../protocol/app-server/content-identity';
import type { AppServerClient } from '../../client/app-server';

export { readContentText } from '../../client/content-text';
import { PagedOriginal, readContentText, TEXT_PAGE } from '../../client/content-text';
import { classifyTraceError, rawTraceErrorDetail, type TraceReadErrorKind } from '../../client/trace-errors';
import { TraceErrorNotice } from '../trajectory/TraceErrorNotice';
import { OriginalViewer } from './OriginalViewer';

function advancingPublication(previous: readonly ContentRef[], next: readonly ContentRef[]): boolean {
  return previous.length === next.length && previous.length > 0
    && previous.every((before, index) => extendsLiveText(before, next[index]!));
}

function settledPublication(previous: readonly ContentRef[], next: readonly ContentRef[]): boolean {
  if (previous.length !== 1 || next.length !== 1) return false;
  const [before] = previous, [after] = next;
  return before.source.type === 'live_publication_prefix' && after.source.type === 'canonical_message_block'
    && before.conversation_id === after.conversation_id
    && before.source.component === 'payload' && after.source.component === 'payload'
    && before.representation === 'utf8_text' && after.representation === 'utf8_text'
    && after.source.locator.type === 'by_message_id' && after.source.locator.message_id === before.source.message_id
    && before.source.block_index === after.source.block_index && before.readable_end === after.readable_end;
}

/** Transport chunks are assembled inside the selected content's normal view. */
export function SourceContent({ client, target, agentId, bindings, owned, read, explicit = false, children, fallback, presentationOwner, inlineText, aborted = false, onRetry }: {
  client?: AppServerClient; target?: AttachmentTarget; agentId?: string; bindings: ContentBinding[];
  owned: () => boolean; read?: (ref: ContentRef, offset: number, current: () => boolean) => Promise<ContentChunk>;
  explicit?: boolean; children?: (text: string) => ReactNode; fallback?: ReactNode;
  /** A logical presentation scope retains released text, never read capabilities. */
  presentationOwner?: symbol; inlineText?: string; aborted?: boolean; onRetry?: () => void;
}) {
  const latestOwned = useRef(owned); latestOwned.current = owned;
  const [retryCount, setRetryCount] = useState(0);
  const selected = bindings.filter(binding => explicit || binding.deferred);
  const scope = JSON.stringify([target, agentId]), references = selected.map(binding => binding.content_ref);
  const identity = JSON.stringify([scope, references.map(contentRefKey), retryCount]);
  const latest = useRef({ identity, client, read, presentationOwner }); latest.current = { identity, client, read, presentationOwner };
  const enabled = owned() && selected.length > 0;
  const liveSource = enabled && references.length === 1 && isLiveText(references[0]) && references[0].readable_end <= TEXT_PAGE
    ? contentSourceKey(references[0]) : undefined;
  const live = useMemo(() => new LiveText((ref, offset, _max, current) =>
    read ? read(ref, offset, current) : client!.reads.readContent(target!, agentId, ref, offset, current)),
  [client, scope, read, presentationOwner, liveSource]);
  type Body = { identity: string; references: ContentRef[]; text: (string | PagedOriginal)[] };
  const snapshot = useReadSnapshot<{ body?: Body; error?: string; errorKind?: TraceReadErrorKind; identity: string }>((signal, publish, previous) => {
    if (!read && (!client || !target)) return;
    const current = () => !signal.aborted && latest.current.identity === identity && latest.current.client === client && latest.current.read === read && latest.current.presentationOwner === presentationOwner && latestOwned.current();
    const fail = (error: unknown) => {
      if (current()) publish({ identity, body: previous?.body, error: rawTraceErrorDetail(error), errorKind: classifyTraceError(error) });
    };
    const ref = references[0];
    if (liveSource) {
      const prefix = live.follow({ ref, current, failed: fail, publish: (loaded, text) => {
        publish({identity, body: {identity, references: [loaded], text: [text]}});
      } });
      if (ref.readable_end === 0 || prefix && prefix !== previous?.body?.text[0]) {
        publish({identity, body: {identity, references, text: [prefix]}});
      }
      return;
    }
    live.clear();
    const cache = new ContentCache((ref, offset, _max, current) => read ? read(ref, offset, current) : client!.reads.readContent(target!, agentId, ref, offset, current));
    signal.addEventListener('abort', () => cache.clear());
    void (async () => {
      const text: (string | PagedOriginal)[] = [];
      for (const [index, ref] of references.entries()) {
        if (ref.readable_end <= TEXT_PAGE) {
          text.push(await readContentText(cache, ref, current));
          continue;
        }
        const prior = previous?.body?.text[index];
        const before = previous?.body?.references[index];
        const pageOwner = prior instanceof PagedOriginal && before && extendsLiveText(before, ref)
          ? prior.pageOwner : undefined;
        text.push(new PagedOriginal((at, owns) => cache.read(ref, at, () => current() && owns()),
          ref.readable_end, ref.representation === 'binary_bytes', pageOwner));
      }
      if (current()) publish({ identity, body: { identity, references, text } });
    })().catch(fail);
  }, [scope, client, read, presentationOwner, enabled], enabled, identity);
  const body = snapshot?.body;
  const loaded = body && (body.identity === identity || advancingPublication(body.references, references)) ? body : undefined;
  const error = snapshot?.identity === identity ? snapshot.error : undefined;
  const errorKind = snapshot?.identity === identity ? snapshot.errorKind : undefined;
  const released = useRef<{ owner: symbol; references: ContentRef[]; text: string[] }>(undefined);
  const displayReferences = selected.length ? references : bindings.map(binding => binding.content_ref);
  const previous = released.current;
  const exact = previous && previous.references.length === displayReferences.length && previous.references.every((ref, index) => contentRefKey(ref) === contentRefKey(displayReferences[index]));
  const retainsReleased = previous && (exact || advancingPublication(previous.references, displayReferences)
    || aborted && settledPublication(previous.references, displayReferences));
  if (!presentationOwner || previous && (previous.owner !== presentationOwner || !retainsReleased)) released.current = undefined;
  if (loaded && presentationOwner && loaded.text.every(value => typeof value === 'string')) released.current = { owner: presentationOwner, references: loaded.references, text: loaded.text };
  if (!selected.length && presentationOwner && inlineText !== undefined && displayReferences.length === 1 && displayReferences[0].representation === 'utf8_text' && new TextEncoder().encode(inlineText).length === displayReferences[0].readable_end) released.current = { owner: presentationOwner, references: displayReferences, text: [inlineText] };
  if (!selected.length && inlineText === undefined) return null;
  const text = selected.length ? (loaded ?? released.current)?.text : [inlineText!];
  const handleRetry = () => {
    if (errorKind === 'read_cut_expired' || errorKind === 'offline' || errorKind === 'stale_scope') {
      onRetry?.();
    }
    setRetryCount(count => count + 1);
  };
  return <>{error && <TraceErrorNotice error={error} errorKind={errorKind} onRetry={handleRetry} />}
    {text ? text.map((text, index) => <Fragment key={index}>{text instanceof PagedOriginal ? <OriginalViewer source={text} owned={owned} onRetry={onRetry}/> : children ? children(text) : <pre>{text}</pre>}</Fragment>)
      : !error && <Fragment key={0}>{fallback}</Fragment>}
  </>;
}
