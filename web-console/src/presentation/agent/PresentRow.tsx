import { blockCss } from './blockCss';
import { ToolInspectionButton } from './ToolCard';
import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Source-derived; see PROVENANCE.md. */
import { useState } from 'react';
import { DisclosureRow } from '../primitives/DisclosureRow';
import { IconDeliverDocOutline14 } from '../primitives/icons';
import { toolCss } from './toolCss';

/** One present call's native phase, declared paths and recorded result text. */
export interface PresentRowView {
  readonly id?: string;
  readonly phase: 'preparing' | 'running' | 'ok' | 'error' | 'stopped';
  /** Paths from the published arguments: intent, never a delivery. */
  readonly paths: string;
  /** Result or failure text; empty before settlement. */
  readonly details: string;
}

export function PresentRow({ row, inspect }: { row: PresentRowView; inspect?: () => Promise<void> }) {
  const tx = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const expandable = row.details !== '';
  return <div className="rounded-sm" data-tool-call-id={row.id} data-tool-name="present">
    <div className={toolCss.root} data-tool="present" data-state={row.phase === 'preparing' ? 'running' : row.phase} data-present-phase={row.phase}
      aria-label={row.phase === 'preparing' ? tx('tools:present.preparing') : undefined}>
      <DisclosureRow
        icon={<IconDeliverDocOutline14/>} title={tx('tools:present.title')} open={expanded && expandable} expandable={expandable}
        expandOnRowClick keepContentWhenOpen onToggle={() => setExpanded(value => !value)}
        collapsedContent={<><span className={blockCss.separator} aria-hidden/><span className={toolCss.summary}>
          <span className="shrink-0">{tx(`tools:present.${row.phase}`)}</span>
          {row.phase !== 'preparing' && <span className="overflow-hidden text-ellipsis whitespace-nowrap ml-[8px]">{row.paths}</span>}
        </span></>}>
        {expanded && expandable && <div className={toolCss.bodyWrap}><pre className={`${blockCss.panel} ${blockCss.code} text-muted-foreground whitespace-pre-wrap wrap-anywhere`}>{row.details}</pre>{inspect && <ToolInspectionButton inspect={inspect}/>}</div>}
      </DisclosureRow>
    </div>
  </div>;
}
