import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted TurnProcessNodeView; see PROVENANCE.md. */
import { blockCss } from './blockCss';
import { IconChevronDownOutline14 } from '../primitives/icons';
export function TurnProcess({ id, open, toggle, tools, messages, start, end, outcome, stopped, durationMs }: { id: string; open: boolean; toggle?: () => void; tools: number; messages: number; start?: string; end?: string; outcome?: string; stopped?: boolean; durationMs?: number }) {
 const tx = useTranslation();
 if (outcome === 'running' && !toggle) return null;
 const seconds = outcome === 'incomplete_at_cut' ? undefined : durationMs !== undefined ? Math.max(1, Math.floor(durationMs / 1000)) : start && end ? Math.max(1, Math.floor((Date.parse(end) - Date.parse(start)) / 1000)) : undefined;
 const duration = seconds === undefined ? undefined : seconds < 60 ? tx('agent:duration.seconds', { n: seconds }) : tx('agent:duration.minutes-seconds', { m: Math.floor(seconds / 60), s: seconds % 60 });
 const status = outcome === 'running' ? tx('agent:turn-process.running') : stopped ? tx('agent:turn-process.stopped')
 : outcome === 'cancelled' ? tx('agent:turn-process.cancelled') : outcome === 'incomplete_at_cut' ? tx('agent:turn-process.incomplete')
 : outcome && outcome !== 'completed' ? tx('agent:turn-process.failed') : tx('agent:turn-process.worked');
 const label = (!outcome || outcome === 'completed') && duration ? tx('agent:copy.took-value', { p0: duration }) : status;
 return <><span className="sr-only" role="status" aria-live="polite" aria-atomic="true">{status}</span><button type="button" className={`${blockCss.prose} group/turnprocess flex w-full min-w-0 items-center border-b border-border pb-2 text-left text-process-foreground cursor-pointer transition-colors duration-100 disabled:cursor-default enabled:focus-visible:text-foreground enabled:hover:text-foreground motion-reduce:transition-none`} data-open={open || undefined} data-turn-process={id} data-turn-process-tool-calls={tools} data-turn-process-messages={messages} disabled={!toggle} aria-expanded={toggle ? open : undefined} onClick={event => { event.currentTarget.focus(); toggle?.(); }}>
 <span className="truncate">{label.split(/(\d+)/).map((part, index) => /^\d+$/.test(part) ? <span key={index} className="font-mono tabular-nums">{part}</span> : part)}</span>{toggle && <IconChevronDownOutline14 className="flex-none w-[14px] h-[14px] ml-[4px] [color:inherit] transition-transform duration-100 motion-reduce:transition-none group-data-[open]/turnprocess:rotate-180"/>}
 </button></>;
}
