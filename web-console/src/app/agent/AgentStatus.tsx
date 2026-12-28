import { blockCss } from '../../presentation/agent/blockCss';
import { statusIdentity } from '../../../../protocol/app-server/projection';
import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted ContextInjectionRow chrome; native status semantics. See PROVENANCE.md. */
import { useState } from 'react';
import type { AgentStatusView, RuntimeClientStatusSection } from '../../../../protocol/app-server/v106';
import { agentStatusFacets, agentStatusModules } from '../../bindings/agent-status';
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
  const modules = agentStatusModules(status);
  return <div className="flex w-full min-w-0 flex-col gap-1 text-muted-foreground" role="note" aria-label={tx('agent:agent-status.agent-status')} data-agent-status={statusIdentity(status)}>
    {modules.size ? [...modules].map(([name, sections]) =>
      <StatusRow key={name} name={name} sections={sections} status={status} combined={modules.size > 1}/>
    ) : <StatusRow status={status} sections={[]}/>}
  </div>;
}

function CombinedInput({ status }: { status: AgentStatusView }) {
  const tx = useTranslation();
  const [open, setOpen] = useState(false);
  return <details className="mt-[6px]" onToggle={event => setOpen(event.currentTarget.open)}>
    <summary className="cursor-pointer">{tx('agent:agent-status.combined-input')}</summary>
    {open && <div className="text-tool-foreground"><StatusInput status={status}/></div>}
  </details>;
}

function StatusRow({ status, name, sections, combined }: {
  status: AgentStatusView;
  name?: string;
  sections: RuntimeClientStatusSection[];
  combined?: boolean;
}) {
  const tx = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const facets = expanded ? agentStatusFacets(tx, sections) : [];
  const scope = useSubagents();
  return <DisclosureRow className="data-[open]:pb-1"
      icon={<IconContextInjectionOutline16 size={14} />} title={tx('agent:agent-status.context-injection')} open={expanded} expandable expandOnRowClick
      keepContentWhenOpen onToggle={() => setExpanded(value => !value)}
      collapsedContent={name && <><span className={`${blockCss.separator} opacity-60`} aria-hidden/><span className={blockCss.summary}>{name}</span></>}>
      <div data-injection-body className={`${blockCss.code} box-border mt-1 mb-0 ml-(--message-inset) mr-0 max-h-[141px] overflow-auto overscroll-contain rounded-[12px] bg-context-surface pt-[10px] pr-4 pb-3 pl-3 text-muted-foreground wrap-anywhere`}>
        {facets.map((facet, index) => <dl key={index} className="m-0 mb-[6px]" data-status-section={facet.kind}>
          <dt className={facet.kind === 'temporal' ? 'sr-only' : undefined}>{facet.label}</dt>
          <dd className="m-0">{facet.kind === 'temporal' ? facet.values.join(' · ') : facet.values.map((value, index) => {
            const task = facet.tasks?.[index];
            const agent = task?.kind === 'child' && scope?.agents.find(child => child.agent_id === task.id);
            return <div key={index}>{value}
              {task?.kind === 'job' && task.id && <LinkedJob jobId={task.id}/>}
              {agent && scope && <Button variant="ghost" size="sm" onClick={() => scope.open(agent.agent_id)}>{tx('common:subagents.open', { name: agent.title })}</Button>}
            </div>;
          })}</dd>
        </dl>)}
        {combined ? <>
          {sections.map((section, index) => section.type === 'code_mode' &&
            <div key={index} className="whitespace-pre-wrap text-tool-foreground">{JSON.stringify(section.changes, null, 2)}</div>)}
          <CombinedInput status={status}/>
        </> : <>
          <div className="mb-[2px]"><span className="sr-only">{tx('agent:agent-status.input')}</span>{name}</div>
          <div className="text-tool-foreground"><StatusInput status={status}/></div>
        </>}
      </div>
    </DisclosureRow>;
}
