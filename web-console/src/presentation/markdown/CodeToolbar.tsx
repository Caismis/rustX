/* Copyright (c) 2026 DeepSeek. MIT. Adapted from CodeToolbar; see PROVENANCE.md. */
import type { ReactNode } from 'react';
import { useTranslation } from '../../locale/react';
import { IconCheckOutline14, IconCopyOutline16, IconNowrapFill16, IconWrapFill16 } from '../primitives/icons';
import { Tooltip } from '../primitives/Tooltip';
import { supportsHighlighting } from './highlight';

const action = 'inline-flex size-6 items-center justify-center p-0 border-0 rounded-[8px] text-muted-foreground bg-transparent cursor-pointer hover:bg-accent focus-visible:[outline:1px_solid_var(--ring)] focus-visible:outline-offset-2';

export function CodeAction({ label, onClick, children }: { label: string; onClick: () => void; children: ReactNode }) {
  return <Tooltip label={label} side="top">
    <button type="button" className={action} aria-label={label} onClick={onClick}>{children}</button>
  </Tooltip>;
}

export function CodeToolbar({ lang, copied, copyLabel, copiedLabel, onCopy, wrapped, onWrap, viewToggle }: {
  lang?: string; copied: boolean; copyLabel: string; copiedLabel: string; onCopy: () => void;
  wrapped: boolean; onWrap?: () => void; viewToggle?: ReactNode;
}) {
  const tx = useTranslation();
  const wrapLabel = tx('common:markdown.wrap');
  const clipboardLabel = copied ? copiedLabel : copyLabel;
  return <div className="flex select-none items-center justify-between gap-3 pt-[10px] pr-[18px] pb-2 pl-[22px] bg-context-surface rounded-t-[inherit] text-muted-foreground [font:11px/18px_var(--font-sans)]" data-code-block-banner>
    <span className="min-w-0 truncate font-mono text-process-foreground">{supportsHighlighting(lang) || lang === 'mermaid' ? lang : tx('common:markdown.code')}</span>
    <div className="flex shrink-0 items-center gap-1">
      {viewToggle}
      {onWrap && <Tooltip label={wrapped ? tx('common:markdown.unwrap') : wrapLabel} side="top">
        <button type="button" className={action} aria-label={wrapLabel} aria-pressed={wrapped} onClick={onWrap}>
          {wrapped ? <IconNowrapFill16 size={14}/> : <IconWrapFill16 size={14}/>}
        </button>
      </Tooltip>}
      <CodeAction label={clipboardLabel} onClick={onCopy}>
        {copied ? <IconCheckOutline14/> : <IconCopyOutline16 size={14}/>}
      </CodeAction>
    </div>
  </div>;
}
