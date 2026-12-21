import { attemptOwnerKey } from '../../../../protocol/app-server/attempt-identity';
import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted from MessageIconActions; see PROVENANCE.md. */
import { useEffect, useState, useRef, type ReactNode } from 'react';
import type { CompletedResponseView } from '../../../../protocol/app-server/v102';
import { writeClipboard } from '../../presentation/primitives/clipboard';
import { Tooltip } from '../../presentation/primitives/Tooltip';
import { IconCopyOutline16, IconCheckOutline16, IconBranchOutline16, IconRefreshOutline16 } from '../../presentation/primitives/icons';
import type { ResponseAction } from '../commands/native';
import { turnAnchor } from '../../client/transcript';
import { TurnUsage } from './UsageStats';
import { useConversationPreferences } from '../conversation-preferences';
import { turnTailCss } from './turnTailCss';
import { messageContentBinding, observationSourceIdentity, useContentSource } from './ObservationSource';
import { ContentCache } from '../../../../protocol/app-server/content-cache';
import { PagedOriginal, readContentText, STRUCTURED_BYTES } from '../../client/content-text';
import { OriginalViewer } from './OriginalViewer';
import { Drawer, DrawerPopup } from '@/components/ui/drawer';
import { StateDot } from '../../presentation/primitives/StateDot';

export function MessageTime({ time }: { time?: string | null }) {
  const tx = useTranslation();
  return time ? <time className={turnTailCss.time} dateTime={time} title={new Date(time).toLocaleString(tx.language)}>{new Date(time).toLocaleTimeString(tx.language, { hour: '2-digit', minute: '2-digit' })}</time> : null;
}
export function CopyMessage({ text, messageId, includeRefusals = false }: { text: string | ((current: () => boolean) => Promise<string>); messageId?: string | null; includeRefusals?: boolean }) {
  const tx = useTranslation();
  const { source, read } = useContentSource(), latest = useRef(source); latest.current = source;
  const mounted = useRef(true); useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  const [status, setStatus] = useState<'idle' | 'copied' | 'failed'>('idle');
  const [preview, show] = useState<{ parts: (string | PagedOriginal)[]; index: number; current: () => boolean }>();
  const part = preview?.parts[preview.index];
  const label = status === 'idle' ? tx('agent:copy.copy') : status === 'copied' ? tx('agent:copy.copied') : tx('agent:copy.copy-failed');
  useEffect(() => {
    if (status === 'idle') return;
    const timer = setTimeout(() => setStatus('idle'), 3000);
    return () => clearTimeout(timer);
  }, [status]);
  return <><Tooltip label={label} side="bottom"><button type="button" className={turnTailCss.action} aria-label={label} onClick={() => {
    const identity = JSON.stringify(observationSourceIdentity(source));
    const current = () => mounted.current && (!source || latest.current?.client === source.client && JSON.stringify(observationSourceIdentity(latest.current)) === identity && source.owned());
    void (async () => {
      let value = typeof text === 'string' ? text : await text(current);
      const message = source?.messages?.find(message => message.id === messageId) ?? [source?.transcript, source?.history].flatMap(page => page?.entries?.flatMap(entry => entry.item.type === 'message' ? [entry.item.message] : []) ?? []).find(message => message.id === messageId);
      if (message && message.role !== 'tool' && source) {
        const cache = new ContentCache((ref, offset, _max, current) => read(ref, offset, current));
        try {
          const parts: (string | PagedOriginal)[] = [];
          let bytes = 0;
          for (const [index, block] of message.content.entries()) if (block.type === 'text' || includeRefusals && block.type === 'refusal') {
            const binding = messageContentBinding(source, message.id, index);
            if (!binding) { parts.push(block.text); continue; }
            const ref = binding.content_ref;
            bytes += ref.readable_end;
            parts.push(bytes > STRUCTURED_BYTES
              ? new PagedOriginal((offset, owns) => cache.read(ref, offset, owns), ref.readable_end)
              : await readContentText(cache, ref, current));
          }
          if (bytes > STRUCTURED_BYTES) {
            if (current()) show({ parts, index: 0, current });
            return;
          }
          value = parts.join('');
        } finally { cache.clear(); }
      }
      if (current()) { const ok = await writeClipboard(value); if (current()) setStatus(ok ? 'copied' : 'failed'); }
    })().catch(() => { if (current()) setStatus('failed'); });
  }}>{status === 'copied' ? <IconCheckOutline16/> : <IconCopyOutline16/>}</button></Tooltip>
    {preview?.current() && <Drawer open onOpenChange={open => { if (!open) show(undefined); }}>
      <DrawerPopup aria-label={label} className="overflow-auto whitespace-pre-wrap break-words">
        {preview.parts.length > 1 && <nav>
          <button type="button" disabled={!preview.index} onClick={() => show({ ...preview, index: preview.index - 1 })}>↤</button>
          {preview.index + 1} / {preview.parts.length}
          <button type="button" disabled={preview.index + 1 === preview.parts.length} onClick={() => show({ ...preview, index: preview.index + 1 })}>↦</button>
        </nav>}
        {part instanceof PagedOriginal ? <OriginalViewer key={preview.index} source={part} owned={preview.current}/> : part}
      </DrawerPopup>
    </Drawer>}</>;
}
export function TurnTail({ text, response, onHistorical, disabled, lineageSwitchSafe, latest = false, forking = false, children }: { text: string; response: CompletedResponseView; onHistorical?: (action: ResponseAction, response: CompletedResponseView) => void; disabled?: boolean; lineageSwitchSafe: boolean; latest?: boolean; forking?: boolean; children?: ReactNode }) {
  const tx = useTranslation();
  const [{ performanceUsage }] = useConversationPreferences();
  const actions = <div className={turnTailCss.actions} data-clock="end" aria-label={tx('agent:turn-tail.completed-turn')} data-chat-turn-owner={turnAnchor(response.origin)} data-response-reveal={latest || forking ? 'always' : 'hover'} data-turn-tail={attemptOwnerKey(response.origin)}>
    <CopyMessage text={text} messageId={response.closing_message_id}/>
    {onHistorical && <>
      {/* rustX's Retry replays the original input on a sibling branch; it sits
          where Harness seats extra actions, between copy and branch. */}
      {response.retry_locator && <Tooltip label={tx('agent:turn-tail.retry')} side="bottom"><button className={turnTailCss.action} type="button" aria-label={tx('agent:turn-tail.retry')} disabled={disabled || !lineageSwitchSafe} onClick={() => onHistorical('retry', response)}><IconRefreshOutline16/></button></Tooltip>}
      <Tooltip label={tx(forking ? 'common:session-product.forking' : 'agent:turn-tail.branch')} side="bottom"><button className={turnTailCss.action} type="button" aria-label={tx('agent:turn-tail.branch')} aria-busy={forking || undefined} disabled={disabled || forking} onClick={() => onHistorical('fork', response)}>{forking ? <StateDot state="ongoing"/> : <IconBranchOutline16/>}</button></Tooltip>
    </>}
    <span className={turnTailCss.endInfo}>
      {performanceUsage === 'detailed' && response.usage && <TurnUsage usage={response.usage} models={response.models ?? []}/>}
      <MessageTime time={response.completed_at}/>
    </span>
  </div>;
  return children ? <div className={turnTailCss.root} data-chat-flow-kind="turn-tail">{children}{actions}</div> : <div className={turnTailCss.root} data-chat-flow-kind="turn-tail">{actions}</div>;
}
