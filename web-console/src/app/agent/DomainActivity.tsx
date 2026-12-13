import { parseModelToolCall } from '../../../../protocol/app-server/model-tool-call';
import { IconAgentPresetOutline16, IconChecklistOutline14 } from '../../presentation/primitives/icons';
import { subagentToolDetails } from '../../bindings/subagent-tool-details';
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
  let details = view.state === 'success' && body?.status.type === 'success' ? recordedToolDetails(tool.tool_id, body.content, tx) : undefined;
  const result = subagentToolDetails(tool);
  const jobId = parseModelToolCall(tool.state.arguments)?.arguments.job_id;
  const target = typeof jobId === 'string' ? jobId : undefined;
  if (domain.domain === 'agent' && view.state === 'success' && body?.status.type === 'success') {
    // Human titles and outcomes come only from this receipt. The current roster
    // supplies navigation authority, never replacement historical state/text.
    if (result.items.length || result.count === 0) details = {
      items: result.items.map(item => ({ title: item.name ?? item.agentId ?? item.text ?? '',
        agentId: item.agentId && scope?.agents.some(agent => agent.agent_id === item.agentId) ? item.agentId : undefined,
        subtitle: item.name ? item.agentId : undefined, description: item.name || item.agentId ? item.text : undefined,
        badge: item.status ? { label: tx(item.status), tone: item.tone === 'done' ? 'success' : item.tone === 'error' ? 'error' : item.tone === 'warning' ? 'warning' : item.tone === 'ongoing' ? 'info' : 'neutral' } : undefined,
      })),
      summary: result.count !== undefined ? tx('common:subagents.count', { count: result.count }) : result.task ?? result.target,
      empty: tx('common:subagents.empty'),
    };
  }
  return <div data-activity-domain={domain.domain}><ToolCard inspect={inspect} onOpenAgent={id => scope?.open(id)} tool={{ ...view,
    icon: domain.domain === 'job' ? <IconChecklistOutline14/> : <IconAgentPresetOutline16 size={14}/>,
    title: tx(domain.title), details, summary: details?.summary ?? details?.empty ?? (view.state === 'failure' || view.state === 'uncertain' || view.state === 'cancelled' ? view.summary : result.task ?? result.target ?? target ?? ''),
  }}/></div>;
}
