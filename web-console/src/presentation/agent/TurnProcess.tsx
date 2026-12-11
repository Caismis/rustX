import type { TurnProcessView } from '../../../../protocol/app-server/v88';
import { stoppedTurn } from '../../bindings/model-retry';
import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted TurnProcessNodeView; see PROVENANCE.md. */
import { IconChevronDownOutline14 } from '../primitives/icons';
export function TurnProcess({ id, open, toggle, tools, messages, start, end, outcome, cancellationReason, failure, durationMs }: { id: string; open: boolean; toggle?: () => void; tools: number; messages: number; start?: string; end?: string; outcome?: TurnProcessView['outcome']; cancellationReason?: TurnProcessView['cancellation_reason']; failure?: TurnProcessView['failure']; durationMs?: number }) {
 const tx = useTranslation();
 // Running work has one status at the tail. The duration header appears only
 // after native settlement, without a second clock above streaming content.
 if (outcome === 'running') return null;
 const seconds = outcome === 'incomplete_at_cut' ? undefined : durationMs !== undefined ? Math.max(1, Math.floor(durationMs / 1000)) : start && end ? Math.max(1, Math.floor((Date.parse(end) - Date.parse(start)) / 1000)) : undefined;
 const duration = seconds === undefined ? undefined : seconds < 60 ? tx('agent:duration.seconds', { n: seconds }) : tx('agent:duration.minutes-seconds', { m: Math.floor(seconds / 60), s: seconds % 60 });
 const status = stoppedTurn(outcome, cancellationReason, failure) ? tx('agent:turn-process.stopped')
 : outcome === 'cancelled' ? tx('agent:turn-process.cancelled') : outcome === 'incomplete_at_cut' ? tx('agent:turn-process.incomplete')
 : outcome && outcome !== 'completed' ? tx('agent:turn-process.failed') : tx('agent:turn-process.worked');
 const label = (!outcome || outcome === 'completed') && duration ? tx('agent:copy.took-value', { p0: duration }) : status;
 return <><span className="absolute w-[1px] h-[1px] p-0 -m-[1px] overflow-hidden [clip-path:inset(50%)] whitespace-nowrap border-0" role="status" aria-live="polite" aria-atomic="true">{status}</span><button type="button" className="group/turnprocess box-border flex items-center w-full min-w-0 h-[calc(33px+var(--dsh-content-font-delta,0px))] pt-0 px-0 pb-[8px] border-none [border-bottom:0.5px_solid_var(--dsw-alias-border-l2)] bg-none [color:var(--dsw-alias-label-tertiary)] [font-size:var(--dsh-content-font-size,14px)] cursor-pointer text-left transition-colors duration-100 disabled:cursor-default not-disabled:focus-visible:[color:var(--dsw-alias-label-secondary)] hover:not-disabled:[color:var(--dsw-alias-label-secondary)] motion-reduce:transition-none" data-open={open || undefined} data-turn-process={id} data-turn-process-tool-calls={tools} data-turn-process-messages={messages} disabled={!toggle} aria-expanded={toggle ? open : undefined} onClick={event => { event.currentTarget.focus(); toggle?.(); }}>
 <span className="min-w-0 overflow-hidden text-[inherit] leading-[calc(24px+var(--dsh-content-font-delta,0px))] text-ellipsis whitespace-nowrap">{label.split(/(\d+)/).map((part, index) => /^\d+$/.test(part) ? <span key={index} className="[font-family:var(--ds-font-family-code),monospace] tabular-nums">{part}</span> : part)}</span>{toggle && <IconChevronDownOutline14 className="flex-none w-[14px] h-[14px] ml-[4px] [color:inherit] transition-transform duration-100 motion-reduce:transition-none group-data-[open]/turnprocess:rotate-180"/>}
 </button></>;
}
