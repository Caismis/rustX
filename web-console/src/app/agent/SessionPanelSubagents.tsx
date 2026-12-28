import { useMemo, useState } from 'react';
import type { RuntimeClientAgent } from '../../../../protocol/app-server/v106';
import { useTranslation } from '../../locale/react';
import type { AppServerClient } from '../../client/app-server';
import { useClientSelector } from '../../client/selectors';
import { HoverCard, HoverCardGroup } from '../../presentation/primitives/HoverCard';
import { JobStateDot } from './JobStateDot';
import { useJobsSessionStore } from './jobs-store';
import { jobActive } from './job-state';
import { duration, finishedTime, useActivityClock } from './activity-time';
import { formatTokens } from './token-format';
import { Tooltip } from '../../presentation/primitives/Tooltip';
import { IconClockOutline16, IconChevronDownOutline14, IconChevronRightOutline14, IconChevronUpOutline14 } from '../../presentation/primitives/icons';
import { useSubagents } from './subagent-context';
import { agentDuration, agentName, agentDot, agentRunning, agentStatus } from './subagent-state';
import { backgroundJobsCss as styles } from './backgroundJobsCss';
import css from './SessionPanelSubagents.module.css';

function priority(agent: RuntimeClientAgent) {
  if (agent.state === 'active' && agent.observation.activity.type === 'waiting') return 2;
  return Number(agentRunning(agent));
}

function sessionRootAgents(agents: readonly RuntimeClientAgent[], oneShot?: ReadonlySet<string>) {
  const visible = agents.filter(agent => !oneShot?.has(agent.agent_id));
  const ids = new Set(visible.map(agent => agent.agent_id));
  const roots = visible.filter(agent => !agent.parent_agent_id || !ids.has(agent.parent_agent_id));
  return roots;
}

export function SubagentsRunningIndicator({ sessionId, panelShown }: { sessionId: string; panelShown: boolean }) {
  const tx = useTranslation();
  const scope = useSubagents();
  if (panelShown || !scope || scope.sessionId !== sessionId) return null;
  const running = scope.agents.filter(agent => !scope.oneShot?.has(agent.agent_id) && agentRunning(agent)).length;
  if (running === 0) return null;
  return (
    <span className={css.runningIndicator} data-subagents-running="">
      <span className={css.visuallyHidden}>{tx('common:subagents.count', { count: running })}</span>
    </span>
  );
}

// Finished jobs cost less to hide than child conversations. Keep up to four live rows per folded group.
export function panelFolds(agents: number, running: number, jobs: number, live: number) {
  const limit = Math.min(4, running);
  const hiddenAgents = agents - limit;
  const hiddenJobs = jobs - Math.min(4, live);
  const excess = agents + jobs - 10;
  const jobsFirst = hiddenJobs >= 2 && (hiddenAgents < 2 || live - 4 <= hiddenAgents);
  const foldAgents = hiddenAgents >= 2 && excess > (jobsFirst ? hiddenJobs : 0);
  const foldJobs = hiddenJobs >= 2 && excess > (!jobsFirst && foldAgents ? hiddenAgents : 0);
  return { limit, foldAgents, foldJobs };
}

export function usePanelActivities(client: AppServerClient, sessionId: string) {
  const scope = useSubagents();
  const key = useClientSelector(client, state => `${state.generation}:${sessionId}:${state.views[sessionId]?.target?.conversation_id ?? ''}`);
  const { state } = useJobsSessionStore(client, key);
  const preview = useClientSelector(client, view => view.views[sessionId]?.jobPreview);
  const records = useClientSelector(client, view => view.views[sessionId]?.trace?.page.records);
  const [collapsedKey, setCollapsedKey] = useState<string>();
  const collapsed = collapsedKey === key;
  const agents = useMemo(() => scope?.sessionId === sessionId ? sessionRootAgents(scope.agents, scope.oneShot) : [],
    [scope?.sessionId, scope?.agents, scope?.oneShot, sessionId]);
  const ended = useMemo(() => {
    const times = new Map<string, number>();
    if (!agents.length) return times;
    for (const agent of agents) {
      const last = agent.observation.last_activity_at;
      if (last && !agentRunning(agent)) times.set(agent.activation_id, Date.parse(last));
    }
    for (const record of records ?? []) {
      if (record.kind === 'subagent' && record.native_id && record.timing?.ended_at) times.set(record.native_id, Date.parse(record.timing.ended_at));
    }
    return times;
  }, [agents, records]);
  const ordered = useMemo(() => {
    const time = (agent: RuntimeClientAgent) => (!agentRunning(agent) && ended.get(agent.activation_id)) || Date.parse(agent.started_at);
    return [...agents].sort((left, right) => priority(right) - priority(left) || time(right) - time(left));
  }, [agents, ended]);
  const jobs = state.collapsed ? [] : preview?.filter(job => jobActive(job) || !state.cleared.has(job.job_id)) ?? [];
  const folds = panelFolds(collapsed ? 0 : agents.length, collapsed ? 0 : agents.filter(agentRunning).length, jobs.length, jobs.filter(jobActive).length);
  return { ...folds, agents: ordered, ended, collapsed, toggle: () => setCollapsedKey(collapsed ? undefined : key) };
}

function AgentRow({ agent, now, ended, onOpened }: {
  agent: RuntimeClientAgent; now: number; ended?: number; onOpened?: () => void;
}) {
  const tx = useTranslation();
  const scope = useSubagents()!;
  const [onAside, setOnAside] = useState(false);
  const metrics = scope.metrics[agent.agent_id];
  const tokens = metrics?.statistics.reported_usage?.total_tokens;
  const elapsed = metrics ? duration(agentDuration(metrics, now), tx)
    : agentRunning(agent) ? duration(now - Date.parse(agent.started_at), tx) : undefined;
  const name = agentName(agent);
  const status = agentStatus(agent, tx);
  const time = agentRunning(agent) ? duration(now - Date.parse(metrics?.duration.active?.started_at ?? agent.started_at), tx)
    : ended ? finishedTime(ended, now, tx) : elapsed ?? status;
  const aside = tx('common:subagents.open-aside', { name });
  const icon = <JobStateDot state={agentDot(agent)}/>;
  return <li className={styles.item}>
    <HoverCard grouped disabled={onAside} anchor={
      <div className={`${styles.rowLine} ${styles.rowInteractive}`} data-session-panel-row="" data-agent-id={agent.agent_id}>
        <button type="button" className={styles.row} aria-current={scope.selected?.agent_id === agent.agent_id || undefined}
          aria-label={`${name} ${status}`} onClick={() => { scope.open(agent.agent_id); onOpened?.(); }}>
          <span className={styles.glyph}>{icon}</span>
          <span className={styles.labelCls}>{name}</span>
          <span className={styles.duration}>{time}</span>
        </button>
        {scope.openAside && <Tooltip label={aside} side="bottom" delayMs={500}>
          <button type="button" className={css.asideButton} aria-label={aside}
            onPointerEnter={() => setOnAside(true)} onPointerLeave={() => setOnAside(false)}
            onClick={() => { scope.openAside?.(agent.agent_id); onOpened?.(); }}>
            <IconChevronRightOutline14 size={14}/>
          </button>
        </Tooltip>}
      </div>
    } content={
      <div className={styles.hoverDetails} data-session-panel-details="">
        <div className={styles.hoverLine}>{agent.title || name}</div>
        <div className={styles.hoverStatus}>
          <span className={styles.hoverFact}>{icon}{status} · {tx(agent.once ? 'common:subagents.once' : 'common:subagents.continuable')}</span>
          {elapsed && <span className={styles.hoverFact}><IconClockOutline16 size={14}/>{elapsed}</span>}
          {tokens != null && <span>{tx('agent:usage.count', { count: formatTokens(tokens, tx) })}</span>}
        </div>
      </div>
    }/>
  </li>;
}

export function SubagentsSection({ titleId, activities, onOpened }: {
  titleId?: string; activities: ReturnType<typeof usePanelActivities>; onOpened?: () => void;
}) {
  const tx = useTranslation();
  const [unfolded, setUnfolded] = useState(false);
  const { agents, foldAgents, limit, ended, collapsed, toggle } = activities;
  const shown = foldAgents && !unfolded ? agents.slice(0, limit) : agents;
  const now = useActivityClock(collapsed || !shown.length ? 0 : shown.some(agentRunning) ? 1000 : 30000);
  const title = tx('common:subagents.list');
  return <div className="group/jobs min-w-0" data-subagents-section="">
    <h2 id={titleId} aria-label={title} className="flex items-center min-h-6 text-muted-foreground m-0 [font:var(--type-xxs-12)]">
      <button type="button" className="flex items-center gap-1.5 cursor-pointer hover:text-foreground" aria-label={tx('common:subagents.count', { count: agents.length })}
        aria-expanded={!collapsed} onClick={toggle}>
        {title}
        <span data-activity-badge="total" className="rounded-full min-w-4 h-4 px-1 bg-muted text-[11px] text-center tabular-nums leading-4">{agents.length}</span>
        <IconChevronDownOutline14 size={14} className={collapsed ? '-rotate-90' : styles.onInteraction}/>
      </button>
    </h2>
    {!collapsed && <>
      <HoverCardGroup>
        {shown.length > 0 && <ul className={styles.list} aria-label={title}>
          {shown.map(agent => <AgentRow key={agent.agent_id} agent={agent} now={now ?? Date.now()} ended={ended.get(agent.activation_id)} onOpened={onOpened}/>)}
        </ul>}
      </HoverCardGroup>
      {foldAgents && <button type="button" className={styles.fold} data-fold="" aria-expanded={unfolded} onClick={() => setUnfolded(!unfolded)}>
        {unfolded ? <IconChevronUpOutline14 size={14}/> : <IconChevronDownOutline14 size={14}/>}
        {unfolded ? tx('common:activity.show-less') : tx('common:activity.show-more-count', { count: agents.length - limit })}
      </button>}
    </>}
  </div>;
}
