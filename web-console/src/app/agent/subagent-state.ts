import type { RuntimeClientAgent, AgentStatistics } from '../../../../protocol/app-server/v106';
import type { useTranslation } from '../../locale/react';
import type { StateDotState } from '../../presentation/primitives/StateDot';

// Long titles often contain the entire launch prompt. Keep the stable child
// number when the same agent definition is used for several tasks.
export function agentName(agent: RuntimeClientAgent) {
  const title = agent.title.trim();
  if (title && title.length <= 32 && !title.includes('\n')) return title;
  const heading = title.split(/[：:\n]/, 1)[0].trim();
  if (heading && heading.length <= 24 && !/[。！？，,]/.test(heading)) return heading;
  const number = /-subagent-(\d+)$/.exec(agent.agent_id)?.[1];
  return number ? `${agent.agent} #${number}` : title ? `${Array.from(title).slice(0, 28).join('')}…` : agent.agent;
}

export function childSettlement(tx: ReturnType<typeof useTranslation>, agents: readonly RuntimeClientAgent[], id: string, sender?: string) {
  const activation = /^subagent-(.+)-terminal$/.exec(id)?.[1];
  if (!activation) return;
  const exact = agents.find(agent => agent.activation_id === activation);
  // Only successful reports are child-authored. Runtime notices require the
  // matching activation, never the outcome of a subsequent run.
  const agent = sender ? agents.find(value => value.agent_id === sender) : exact;
  const name = agent ? agentName(agent) : tx('inbound:childNumber', { id: (sender ?? activation).split('-subagent-').at(-1)! });
  const outcome = exact?.activation_state;
  const title = sender ? tx('inbound:childCompleted')
    : outcome === 'cancelled' ? tx('inbound:childStopped')
    : outcome === 'failed' ? tx('inbound:childFailed')
    : outcome === 'timed_out' ? tx('inbound:childTimeout')
    : outcome === 'limit_exceeded' ? tx('inbound:childLimit')
    : outcome === 'interrupted' ? tx('inbound:childInterrupted')
    : tx('inbound:childEnded');
  return { title, name };
}

export const agentRunning = (agent: RuntimeClientAgent) => agent.state === 'active' || agent.state === 'admitting' || agent.state === 'stopping';
/** Native owner state takes precedence over the last activation outcome. */
export function agentDot(agent: RuntimeClientAgent): StateDotState {
  if (agent.state === 'unavailable') return 'error';
  if (agentRunning(agent)) return agent.observation.activity.type === 'waiting' ? 'warning' : 'ongoing';
  return agent.activation_state === 'failed' ? 'error' : agent.activation_state === 'succeeded' ? 'done' : agent.activation_state === 'cancelled' ? 'warning' : 'idle';
}
export function agentStatus(agent: RuntimeClientAgent, tx: ReturnType<typeof useTranslation>) {
  if (agent.state === 'inactive') return agent.activation_state === 'succeeded' ? tx('common:subagents.completed') : tx(`common:state.${agent.activation_state}`);
  if (agent.state === 'active' && agent.observation.activity.type === 'tool_group') return tx('common:activity.tools-active', { count: agent.observation.activity.active });
  if (agent.state === 'active' && agent.observation.activity.type === 'waiting') return tx('common:activity.waiting-for', { state: tx(`common:state.${agent.observation.activity.on.type}`) });
  return tx(`common:activity.${agent.state === 'active' ? 'working' : agent.state === 'admitting' ? 'admitting' : agent.state === 'stopping' ? 'stopping' : 'unavailable'}`);
}

export function agentDuration(metrics: AgentStatistics, now: number) {
  const { settled_ms, active } = metrics.duration;
  return Number(settled_ms) + (active ? Math.max(0, (active.running ? now : Date.parse(active.observed_at)) - Date.parse(active.started_at)) : 0);
}
