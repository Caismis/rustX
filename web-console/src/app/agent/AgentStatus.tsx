import { blockCss } from '../../presentation/agent/blockCss';
import { statusIdentity } from '../../../../protocol/app-server/projection';
import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted ContextInjectionRow chrome; native status semantics. See PROVENANCE.md. */
import { useState } from 'react';
import type { AgentStatusView } from '../../../../protocol/app-server/v101';
import { agentStatusFacets, agentStatusSummary } from '../../bindings/agent-status';
import { DisclosureRow } from '../../presentation/primitives/DisclosureRow';
import { IconContextInjectionOutline16 } from '../../presentation/primitives/icons';

/** One composed Agent Status, drawn subordinate to the runtime-published anchor
 * the transcript placed it at.
 *
 * It is a contextual annotation, not a conversation speaker: no bubble, no user
 * band, no response actions, and no current-state panel. Everything it shows comes
 * from the runtime's closed typed section vocabulary; `rendered` is diagnostics and
 * is never parsed here. The caller owns placement — this component never looks at
 * neighbouring rows, timestamps or array positions. */
export function AgentStatusAnnotation({ status }: { status: AgentStatusView }) {
  const tx = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const facets = agentStatusFacets(tx, status);
  const summary = agentStatusSummary(tx, status);
  return <div className="self-start max-w-full min-w-0 text-muted-foreground" role="note" aria-label={tx('agent:agent-status.agent-status')} data-agent-status={statusIdentity(status)}>
    <DisclosureRow
      icon={<IconContextInjectionOutline16 size={14} />} title={tx('agent:agent-status.agent-status')} open={expanded} expandable={facets.length > 0} expandOnRowClick
      keepContentWhenOpen onToggle={() => setExpanded(value => !value)}
      collapsedContent={summary ? <><span className={blockCss.separator} aria-hidden/><span className={blockCss.summary}>{summary}</span></> : undefined}>
      <dl className={`${blockCss.inset} ${blockCss.detail} flex flex-col gap-1 m-0`}>{facets.map(facet => <div key={facet.kind} className="flex gap-[8px] min-w-0" data-status-section={facet.kind}>
        <dt className="flex-none min-w-[72px] text-muted-foreground">{facet.label}</dt>
        <dd className="flex flex-col min-w-0 m-0 wrap-anywhere">{facet.values.map((value, index) => <span key={index}>{value}</span>)}</dd>
      </div>)}</dl>
    </DisclosureRow>
  </div>;
}
