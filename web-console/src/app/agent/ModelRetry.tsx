/* Copyright (c) 2026 DeepSeek. MIT. Adapted ModelRetryItem; see PROVENANCE.md. */
import { useCallback, useState, useSyncExternalStore, type ReactNode } from 'react';
import { attemptOwnerKey } from '../../../../protocol/app-server/attempt-identity';
import type { ModelRetryChain, ModelRetryEntry } from '../../../../protocol/app-server/v90';
import { modelStepMessageId, retryMessageId } from '../../bindings/model-retry';
import { retryDeadline } from '../../client/model-retry-timing';
import { useTranslation } from '../../locale/react';
import { TextShimmer } from '../../presentation/primitives/TextShimmer';
import type { RequestFeedback } from './AgentTranscript';

export function useModelRetryFeedback(chains: ReadonlyMap<string, ModelRetryChain>, messageIds: ReadonlySet<string>, attached: boolean): RequestFeedback {
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set());
  const messages = new Map<string, ReactNode[]>(), attempts = new Map<string, ReactNode[]>();
  const messageSteps = new Map<string, string>();
  for (const [key, chain] of chains) {
    const latest = chain.entries.at(-1);
    if (!latest) continue;
    const id = latest.started_request_id && retryMessageId(chain.step, latest.started_request_id);
    const message = id && messageIds.has(id) ? id : undefined;
    const logicalAnchor = `message:${modelStepMessageId(chain.step)}`;
    if (message) messageSteps.set(message, logicalAnchor);
    const seats = message ? messages : attempts;
    const seat = message ?? attemptOwnerKey(chain.step);
    const deadline = attached ? retryDeadline(chain.step, latest) : undefined;
    seats.set(seat, [...(seats.get(seat) ?? []), <RetryNotice key={key} entries={chain.entries} latest={latest} attached={attached} deadline={deadline} anchor={message ? undefined : logicalAnchor}
      open={expanded.has(key)} onToggle={open => setExpanded(previous => {
        if (previous.has(key) === open) return previous;
        const next = new Set(previous);
        if (open) next.add(key); else next.delete(key);
        return next;
      })}/>]);
  }
  return { messages, attempts, messageSteps };
}

/** Whole seconds left before a locally anchored deadline, re-read on each second boundary. */
function useRetryCountdown(deadline: number | undefined) {
  const subscribe = useCallback((notify: () => void) => {
    if (deadline === undefined) return () => {};
    let timer: ReturnType<typeof setTimeout> | undefined;
    const tick = () => {
      const remaining = deadline - performance.now();
      if (remaining <= 0) return notify();
      timer = setTimeout(() => { notify(); tick(); }, remaining % 1000 || 1000);
    };
    tick();
    return () => clearTimeout(timer);
  }, [deadline]);
  const seconds = () => deadline === undefined ? undefined : Math.max(0, Math.ceil((deadline - performance.now()) / 1000));
  return useSyncExternalStore(subscribe, seconds, seconds);
}

function RetryNotice({ entries, latest, attached, deadline, anchor, open, onToggle }: {
  entries: ModelRetryEntry[]; latest: ModelRetryEntry; attached: boolean; deadline?: number; anchor?: string; open: boolean; onToggle: (open: boolean) => void;
}) {
  const tx = useTranslation();
  const seconds = useRetryCountdown(deadline);
  const active = attached && latest.state !== 'closed';
  const label = seconds ? tx('agent:retry.countdown', { n: seconds }) : latest.state === 'scheduled' ? tx('agent:retry.waiting')
    : latest.state === 'started' ? tx('agent:retry.active')
      : latest.started_request_id ? tx('agent:retry.started') : tx('agent:retry.cancelled');
  return <details className="group/retry [color:var(--dsw-alias-label-tertiary)] [font-size:var(--dsh-content-font-size-secondary,13px)] leading-[calc(20px+var(--dsh-content-font-delta-secondary,0px))]" open={open} data-chat-anchor-key={anchor} data-model-retry data-active={active || undefined}
    onToggle={event => onToggle(event.currentTarget.open)}>
    <summary className="inline-flex items-center w-fit max-w-full px-0 py-[2px] gap-[7px] rounded-[var(--dsw-radius-sm)] [color:inherit] cursor-pointer list-none select-none [&::-webkit-details-marker]:hidden hover:[color:var(--dsw-alias-label-secondary)] focus-visible:[outline:1.5px_solid_var(--dsw-alias-state-business-primary)] focus-visible:outline-offset-2 after:flex-none after:w-[6px] after:h-[6px] after:mr-[2px] after:[border-right:1.5px_solid_currentcolor] after:[border-bottom:1.5px_solid_currentcolor] after:content-[''] after:-rotate-45 after:transition-transform after:duration-120 motion-reduce:after:transition-none group-open/retry:after:rotate-45"><span className="min-w-0 wrap-anywhere" role="status" data-retry-countdown={seconds ? true : undefined}>
      <TextShimmer active={active}>{label + tx('agent:retry.ordinal', { n: latest.retry_index, max: latest.retry_max })}</TextShimmer>
    </span></summary>
    <ol className="grid gap-[4px] mt-[3px] pl-[14px] list-none wrap-anywhere [font-size:var(--dsh-content-font-size-secondary,13px)] leading-[calc(18px+var(--dsh-content-font-delta-secondary,0px))]">
      {entries.map(entry => <li key={entry.failed_request_id}>
        <div>{tx('agent:retry.entry', { n: entry.retry_index, max: entry.retry_max, recovery: tx(`agent:retry.recovery.${entry.recovery}`) })}</div>
        {entry.retry_delay_ms != null && <div>{tx('agent:retry.delay', { n: entry.retry_delay_ms })}</div>}
        <div><code>{entry.failure_kind}</code>{entry.failure_message && ` · ${entry.failure_message}`}</div>
      </li>)}
    </ol>
  </details>;
}
