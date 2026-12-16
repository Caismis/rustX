import { blockCss } from './blockCss';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted from MessageItem.tsx TurnErrorItem; see PROVENANCE.md. */
import { StateDot } from '../primitives/StateDot';

/** Persistent failure at the terminal turn's transcript position. */
export function TurnError({ title, message, code }: { title: string; message: string; code?: string }) {
  return <div className={`grid grid-cols-[10px_minmax(0,1fr)_auto] gap-[8px] items-start px-0 py-[2px] ${blockCss.detail}`} role="status" data-turn-error>
    <StateDot state="error" className="mt-[5px]"/>
    <div className="min-w-0 wrap-anywhere"><span className="mr-[6px] text-destructive-foreground font-semibold">{title}</span><span className="text-muted-foreground">{message}</span></div>
    {code && <code className={`text-muted-foreground ${blockCss.code} max-w-[12em] wrap-anywhere`}>{code}</code>}
  </div>;
}
