/* Copyright (c) 2026 DeepSeek. MIT. CodeToolbar adapted for an owner-controlled wrap preference; see PROVENANCE.md. */
import { IconCheckOutline14, IconCopyOutline16 } from '../primitives/icons';
import { Tooltip } from '../primitives/Tooltip';
import { supportsHighlighting } from './highlight';
export function CodeToolbar({ lang, label, copied, copyLabel, copiedLabel, onCopy }: { lang?: string | undefined; label: string; copied: boolean; copyLabel: string; copiedLabel: string; onCopy: () => void }) {
  const clipboardLabel = copied ? copiedLabel : copyLabel;
  return <div className="flex items-center justify-between gap-[12px] pt-[10px] pr-[18px] pb-[8px] pl-[22px] bg-[var(--dsl-code-block-background,var(--muted))] rounded-t-[inherit] text-muted-foreground [font:11px/18px_var(--font-sans)]" data-code-block-banner><div className="flex items-baseline gap-[12px] min-w-0"><span className="text-muted-foreground flex-none font-mono">{supportsHighlighting(lang) ? lang : label}</span></div><div className="flex items-center gap-[4px] flex-none"><Tooltip label={clipboardLabel} side="top"><button type="button" className="inline-flex items-center justify-center w-[24px] h-[24px] p-0 border-0 rounded-sm text-muted-foreground bg-transparent cursor-pointer hover:bg-accent focus-visible:[outline:1px_solid_var(--ring,var(--link))] focus-visible:outline-offset-2" aria-label={clipboardLabel} onClick={onCopy}>{copied ? <IconCheckOutline14/> : <IconCopyOutline16 size={14}/>}</button></Tooltip></div></div>;
}
