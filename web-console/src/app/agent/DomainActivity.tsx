import { useState } from 'react';
import { Button } from '@/components/ui/button';
import { Modal } from '../../presentation/primitives/Modal';
import { profileLabel } from '../../bindings/agent-profiles';
import { parseModelToolCall } from '../../../../protocol/app-server/model-tool-call';
import { IconAgentPresetOutline16, IconChecklistOutline14 } from '../../presentation/primitives/icons';
import { blockCss } from '../../presentation/agent/blockCss';
import { StateDot } from '../../presentation/primitives/StateDot';
import { activationReceipt, subagentToolDetails, type Activation, type AgentToolItem, type AgentToolDetails } from '../../bindings/subagent-tool-details';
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
  'tool-agent__spawn': { domain: 'agent', title: 'common:activity.create-agent' },
  'tool-agent__list': { domain: 'agent', title: 'common:activity.agents' },
  'tool-agent__send': { domain: 'agent', title: 'common:activity.message-agent' },
  'tool-agent__answer': { domain: 'agent', title: 'common:subagents.answer' },
  'tool-agent__stop': { domain: 'agent', title: 'common:activity.interrupt-activation' },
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
      : status ? [target, tx(status), task].filter(Boolean).join(' · ')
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
    {receipt.items.map((item, index) => {
      const { name, agentId, text, status, tone, activation, profile } = item;
      const known = activation && scope?.agents.find(agent => agent.agent_id === activation.instance);
      const canOpen = !item.unavailable && (!known || (known.child_conversation_id === activation?.conversation && known.activation_id === activation?.nativeId));
      return <li key={index} className="min-w-0 px-3 py-2">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          {canOpen && activation && scope?.openTask
            ? <TaskLink key={JSON.stringify([scope.owner, activation])} activation={activation} once={!!item.once} open={scope.openTask}/>
            : <span className="min-w-0 flex-[1_1_8rem] font-medium wrap-anywhere">{agentId}</span>}
          {status && <span className={`${blockCss.caption} inline-flex min-w-0 items-center gap-1 text-muted-foreground wrap-anywhere`}>
            <StateDot state={tone === 'ongoing' ? 'idle' : tone ?? 'idle'}/>{tx(status)}
          </span>}
        </div>
        {profile && <span className={blockCss.caption}>{name ?? profileLabel(profile, tx)}</span>}
        {activation && scope?.sessionId
          ? <ActivationReport key={JSON.stringify([scope.owner, activation])} activation={activation} />
          : null}
        {item.reason && <span>{tx(item.reason)}</span>}
        {text && <p className="m-0 mt-1 whitespace-pre-wrap wrap-anywhere">{text}</p>}
        <ReportMetadata item={item}/>
      </li>;
    })}
  </ul>;
}

function TaskLink({ activation, once, open }: {
  activation: Activation; once: boolean; open: (activation: Activation, once: boolean) => Promise<void>;
}) {
  const tx = useTranslation();
  const [state, setState] = useState<'pending' | 'failed'>();
  return <>
    <button type="button" className="min-h-(--message-row-height) min-w-0 flex-[1_1_8rem] cursor-pointer text-left font-medium wrap-anywhere hover:underline"
      aria-busy={state === 'pending'} disabled={state === 'pending'} onClick={async () => {
        setState('pending');
        try { await open(activation, once); setState(undefined); }
        catch { setState('failed'); }
      }}>{activation.task}</button>
    {state === 'failed' && <span role="alert">{tx('common:subagents.observation-retry')}</span>}
  </>;
}

function ReportMetadata({ item }: { item: AgentToolItem }) {
  const tx = useTranslation();
  return <>
    {item.unavailable && <span className="block text-warning-foreground">{tx('common:activity.unavailable')}</span>}
    {item.outcome && <span className="block">{tx(item.outcome)}</span>}
    {item.once && <span className={`${blockCss.caption} block text-muted-foreground`}>{tx('common:subagents.once')}</span>}
    {!!item.jobs?.length && <p className="m-0 wrap-anywhere">{tx('common:subagents.jobs')} · <code>{item.jobs.join(', ')}</code></p>}
    {item.truncated && <span className="block text-warning-foreground">{tx('common:subagents.report-truncated')}</span>}
    {item.archive && <code className="block whitespace-pre-wrap wrap-anywhere">{item.archive}</code>}
    {item.message && <code className={`${blockCss.caption} block text-muted-foreground wrap-anywhere`}>{item.message}</code>}
  </>;
}

function ActivationReport({ activation }: { activation: Activation }) {
  const tx = useTranslation();
  const scope = useSubagents();
  const [read, setRead] = useState<{ item?: AgentToolItem; pending: boolean }>();
  const label = tx('common:subagents.view-report', { task: activation.task, activation: activation.publicId });
  const inspect = async () => {
    const pending = { pending: true };
    setRead(pending);
    const finish = (item?: AgentToolItem) => setRead(previous => previous === pending ? { pending: false, item } : previous);
    if (!scope?.sessionId) return finish();
    const { client, sessionId } = scope;
    const proof = client.getSnapshot().views[sessionId]?.attachmentObservation;
    const current = () => client.isAttachmentObservationCurrent(sessionId, proof);
    if (!proof || !current()) return finish();
    try {
      const { receipt } = await client.request({ method: 'agent/answer', params: {
        target: proof.target, agent_id: activation.instance, activation_id: activation.nativeId,
      } }, 'agent_answer', undefined, current);
      const item = activationReceipt(receipt);
      const bound = item?.activation;
      finish(current() && bound?.instance === activation.instance && bound.conversation === activation.conversation
        && bound.nativeId === activation.nativeId && bound.task === activation.task && bound.publicId === activation.publicId ? item : undefined);
    } catch { finish(); }
  };
  return <>
    <Button size="sm" variant="ghost" className="block h-auto max-w-full whitespace-normal px-0 text-link wrap-anywhere"
      aria-label={label} onClick={inspect}>{tx('common:subagents.report-link', { activation: activation.publicId })}</Button>
    <Modal open={!!read} onClose={() => setRead(undefined)} title={label} closeLabel={tx('common:aria.close')}>
      {read?.pending ? <p role="status">{tx('common:activity.loading')}</p>
        : read?.item ? <div className={`${blockCss.detail} grid gap-3 wrap-anywhere`}>
          {read.item.status && <span>{tx(read.item.status)}</span>}
          <div className="whitespace-pre-wrap">{read.item.text}</div>
          <ReportMetadata item={read.item}/>
        </div> : <p role="alert">{tx('common:subagents.unavailable')}</p>}
    </Modal>
  </>;
}
