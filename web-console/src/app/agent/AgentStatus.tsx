import { blockCss } from '../../presentation/agent/blockCss';
import { statusIdentity } from '../../../../protocol/app-server/projection';
import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted ContextInjectionRow chrome; native status semantics. See PROVENANCE.md. */
import { useState } from 'react';
import type { AgentStatusView } from '../../../../protocol/app-server/v102';
import { agentStatusFacets, agentStatusSummary } from '../../bindings/agent-status';
import { DisclosureRow } from '../../presentation/primitives/DisclosureRow';
import { IconContextInjectionOutline16 } from '../../presentation/primitives/icons';

import { Button } from '@/components/ui/button';
import { LinkedJob } from './LinkedJob';
import { useSubagents } from './subagent-context';
import { useContentSource } from './ObservationSource';
import { SourceContent } from './SourceContent';

function StatusInput({ status }: { status: AgentStatusView }) {
  const tx = useTranslation();
  const { source, read, presentation } = useContentSource();
  const ref = status.rendered_ref;
  const deferred = ref && new TextEncoder().encode(status.rendered).length !== ref.readable_end;
  return <SourceContent bindings={deferred ? [{ content_ref: ref, deferred: true, path: ['rendered'] }] : []}
    owned={source?.owned ?? (() => false)} read={source ? read : undefined} presentationOwner={presentation?.owner}
    inlineText={deferred ? undefined : status.rendered}
    fallback={tx(source?.owned() ? 'common:activity.loading' : 'agent:agent-status.unavailable')}>
    {text => <div className="whitespace-pre-wrap wrap-anywhere">{text}</div>}
  </SourceContent>;
}

export function AgentStatusAnnotation({ status }: { status: AgentStatusView }) {
  const tx = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const facets = agentStatusFacets(tx, status);
  const summary = agentStatusSummary(facets);
  const scope = useSubagents();
  return <div className="self-start max-w-full min-w-0 text-muted-foreground" role="note" aria-label={tx('agent:agent-status.agent-status')} data-agent-status={statusIdentity(status)}>
    <DisclosureRow
      icon={<IconContextInjectionOutline16 size={14} />} title={tx('agent:agent-status.agent-status')} open={expanded} expandable expandOnRowClick
      keepContentWhenOpen onToggle={() => setExpanded(value => !value)}
      collapsedContent={summary ? <><span className={blockCss.separator} aria-hidden/><span className={blockCss.summary}>{summary}</span></> : undefined}>
      <dl className={`${blockCss.inset} ${blockCss.detail} flex flex-col gap-1 m-0`}>{facets.map(facet => <div key={facet.kind} className="flex gap-[8px] min-w-0" data-status-section={facet.kind}>
        <dt className="flex-none min-w-[72px] text-muted-foreground">{facet.label}</dt>
        <dd className="flex flex-col min-w-0 m-0 wrap-anywhere">{facet.values.map((value, index) => {
          const task = facet.tasks?.[index];
          const agent = task?.kind === 'child' && scope?.agents.find(child => child.agent_id === task.id);
          return <div key={index}>{value}
            {task?.kind === 'job' && task.id && <LinkedJob jobId={task.id}/>}
            {agent && scope && <Button variant="ghost" size="sm" onClick={() => scope.open(agent.agent_id)}>{tx('common:subagents.open', { name: agent.title })}</Button>}
          </div>;
        })}</dd>
      </div>)}
        <div>
          <dt>{tx('agent:agent-status.input')}</dt>
          <dd className="m-0 max-h-80 overflow-auto text-foreground"><StatusInput status={status}/></dd>
        </div>
      </dl>
    </DisclosureRow>
  </div>;
}
