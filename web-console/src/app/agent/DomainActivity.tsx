import { parseModelToolCall } from '../../../../protocol/app-server/model-tool-call';
import { IconAgentPresetOutline16, IconChecklistOutline14 } from '../../presentation/primitives/icons';
import { blockCss } from '../../presentation/agent/blockCss';
import { StateDot } from '../../presentation/primitives/StateDot';
import { subagentToolDetails, type AgentToolDetails } from '../../bindings/subagent-tool-details';
import { useSubagents } from './subagent-context';
import { useTranslation } from '../../locale/react';
import type { TranslationKey } from '../../locale/translation';
import { ToolCard } from '../../presentation/agent/ToolCard';
import { toolCard, type CardTool } from '../../bindings/tools';
import { recordedToolDetails } from '../../bindings/recorded-tool-details';

const names: Record<string, { domain: 'job' | 'agent'; title: TranslationKey }> = {
  'tool-job_list': { domain: 'job', title: 'common:activity.jobs' },
  'tool-job_output': { domain: 'job', title: 'common:activity.job-status' },
  'tool-job_kill': { domain: 'job', title: 'common:activity.cancel-job' },
  'tool-subagent': { domain: 'agent', title: 'common:activity.create-agent' },
  'tool-list_agents': { domain: 'agent', title: 'common:activity.agents' },
  'tool-send_message': { domain: 'agent', title: 'common:activity.message-agent' },
  'tool-wait_agent': { domain: 'agent', title: 'common:activity.wait-activation' },
  'tool-interrupt_agent': { domain: 'agent', title: 'common:activity.interrupt-activation' },
};

/** Historical Tool results are evidence, never the current Job/Agent roster. */
export function domainActivity(tool: CardTool) {
  return tool.tool_id == null ? undefined : names[tool.tool_id];
}
export function DomainActivity({ tool, inspect }: { tool: CardTool; inspect?: () => Promise<void> }) {
  const tx = useTranslation(), scope = useSubagents();
  const domain = domainActivity(tool)!, view = toolCard(tool);
  const body = tool.committed_result ?? (tool.state.type === 'settled' ? tool.state.result : undefined);
  if (domain.domain === 'agent') {
    const receipt = subagentToolDetails(tool);
    const { count, items, task, target } = receipt;
    const running = receipt.running ?? 0;
    const status = items[0]?.status;
    const summary = count !== undefined
      ? [tx('common:subagents.count', { count }), running > 0 && tx('tools:agents.running', { count: running })].filter(Boolean).join(' · ')
      : tool.tool_id === 'tool-wait_agent' && status ? [target, tx(status)].filter(Boolean).join(' · ')
      : task ?? target ?? '';
    return <div data-activity-domain="agent"><ToolCard inspect={inspect}
      tool={{ ...view, icon: <IconAgentPresetOutline16 size={14}/>, title: tx(domain.title),
        summary: view.state === 'success' || view.state === 'running' ? summary : view.summary }}
      body={items.length || count === 0 ? <AgentReceipt receipt={receipt}/> : undefined}/></div>;
  }
  const details = view.state === 'success' && body?.status.type === 'success'
    ? recordedToolDetails(tool.tool_id, body.content, tx) : undefined;
  const job = parseModelToolCall(tool.state.arguments)?.arguments.job_id;
  return <div data-activity-domain="job"><ToolCard inspect={inspect} onOpenAgent={id => scope?.open(id)}
    tool={{ ...view, icon: <IconChecklistOutline14/>, title: tx(domain.title), details,
      summary: details?.summary ?? details?.empty ?? (typeof job === 'string' && !view.summary ? job : view.summary) }}/></div>;
}

function AgentReceipt({ receipt }: { receipt: AgentToolDetails }) {
  const tx = useTranslation(), scope = useSubagents();
  if (!receipt.items.length) return <p className={blockCss.inset}>{tx('common:subagents.empty')}</p>;
  return <ul data-agent-receipt className={`${blockCss.result} ${blockCss.detail} max-h-[min(360px,45vh)] list-none divide-y overflow-auto rounded-lg border bg-card p-0`}>
    {receipt.items.map(({ name, agentId, text, status, tone }, index) => {
      const title = name ?? agentId;
      const link = agentId && scope?.agents.some(agent => agent.agent_id === agentId);
      return <li key={index} className="min-w-0 px-3 py-2">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          {title && (link
            ? <button type="button" className="min-h-(--message-row-height) min-w-0 flex-[1_1_8rem] cursor-pointer text-left font-medium wrap-anywhere hover:underline" onClick={() => scope?.open(agentId)}>{title}</button>
            : <span className="min-w-0 flex-[1_1_8rem] font-medium wrap-anywhere">{title}</span>)}
          {status && <span className={`${blockCss.caption} inline-flex min-w-0 items-center gap-1 text-muted-foreground wrap-anywhere`}>
            <StateDot state={tone === 'ongoing' ? 'idle' : tone ?? 'idle'}/>{tx(status)}
          </span>}
        </div>
        {name && agentId && <code className="block wrap-anywhere text-muted-foreground">{agentId}</code>}
        {text && <p className="m-0 mt-1 whitespace-pre-wrap wrap-anywhere">{text}</p>}
      </li>;
    })}
  </ul>;
}
