import { blockCss } from '../../presentation/agent/blockCss';
import {isPlainMessageKind} from '../../../../protocol/app-server/message-kind';
import { useId, useState, type ReactNode } from 'react';
import type { RuntimeClientInboundReceipt, MessageBlock, RuntimeClientPeer } from '../../../../protocol/app-server/v106';
import { useTranslation } from '../../locale/react';
import { DisclosureRow } from '../../presentation/primitives/DisclosureRow';
import { IconAgentPresetOutline16, IconContextInjectionOutline16, IconApiOutline14, IconChevronDownOutline14, IconClockOutline16 } from '../../presentation/primitives/icons';
import { PeerActions, PeerId } from './PeerSession';
import { Content } from './Message';
import { agentName, childSettlement } from './subagent-state';
import { useSubagents } from './subagent-context';
import { toolCss } from '../../presentation/agent/toolCss';
import { backgroundNotice } from '../../bindings/jobs';
import { JobResultDetails } from './JobResultDetails';
import { inboundDelivery, sourceLabel, triggerLabel } from '../../bindings/inbound-labels';
import { jobStateLabel } from '../../bindings/status-labels';

/** Chat styling only: a child's direct parent speaks through the ordinary user
 * seat. Canonical source and provider role remain unchanged. */
export const isUserBubble = (message: MessageBlock, parentAgentId?: string): message is Extract<MessageBlock, { role: 'user' }> => message.role === 'user' && isPlainMessageKind(message.kind)
  && (message.source === 'human' || parentAgentId !== undefined && typeof message.source === 'object' && 'agent' in message.source && message.source.agent.agent_id === parentAgentId);
type Receipt = RuntimeClientInboundReceipt | null;

function TurnTrigger({ title, icon, time, children }: {
  title: string; icon: ReactNode; time?: string | null; children: ReactNode;
}) {
  const tx = useTranslation(), bodyId = useId();
  const [open, setOpen] = useState(false);
  return <section data-turn-trigger className="min-w-0 rounded-[20px] border border-border bg-context-surface text-process-foreground transition-colors duration-100 hover:bg-muted motion-reduce:transition-none">
    <button type="button" className="flex w-full items-center gap-2.5 rounded-[20px] px-4 py-3 text-left cursor-pointer hover:text-tool-foreground focus-visible:-outline-offset-2"
      aria-expanded={open} aria-controls={bodyId} onClick={() => setOpen(value => !value)}>
      <span className="inline-flex flex-none" aria-hidden>{icon}</span>
      <span className={`${blockCss.triggerTitle} min-w-0 flex-1 wrap-anywhere`}>{title}</span>
      {time && <time className="flex-none [font:var(--type-xxs-12)]" dateTime={time}>{new Date(time).toLocaleTimeString(tx.language, { hour: '2-digit', minute: '2-digit' })}</time>}
      <IconChevronDownOutline14 size={12} className={open ? 'flex-none rotate-180' : 'flex-none'}/>
    </button>
    {open && <div id={bodyId} className="flow-root pr-4 pb-3 pl-10 text-tool-foreground [font:var(--type-xxs-12)]">
      <p className="my-2">{tx('inbound:explanation')}</p>
      <div className="max-h-60 overflow-auto whitespace-pre-wrap wrap-anywhere">{children}</div>
    </div>}
  </section>;
}

export function InboundDisclosure({ source, messageId, sender, label, inbound, time, preview, children }: {
  source: string; messageId?: string | null; sender?: string | null; label?: string; inbound?: Receipt; time?: string | null; preview?: string; children: ReactNode;
}) {
  const tx = useTranslation(), [expanded, setExpanded] = useState(false);
  const scope = useSubagents();
  const child = inbound && messageId && (source === 'agent' || source === 'runtime')
    ? childSettlement(tx, scope?.agents ?? [], messageId, sender ?? undefined) : undefined;
  const name = label ?? (source === 'agent' ? tx('common:subagents.list')
    : source === 'runtime' || source === 'fleet' || source === 'external_system' ? tx(`agent:source.${source}`) : tx('agent:message.context'));
  const icon = source === 'job' ? <IconApiOutline14/> : inbound?.trigger === 'scheduled_prompt' ? <IconClockOutline16 size={14}/> : <IconAgentPresetOutline16 size={14}/>;
  // A producer can steer execution without speaking as the user.
  const delivery = inboundDelivery(inbound);
  const body = child ? <><div className="mb-1">{child.name}</div>{children}</> : children;
  const summary = child ? `${child.name} · ${child.title}` : preview;
  if (inbound && !inbound.followup) return <div className="min-w-0 text-muted-foreground" data-inbound-source={source} data-inbound-trigger={inbound?.trigger} data-inbound-delivery={delivery}>
    <DisclosureRow className="data-[open]:pb-1" icon={<IconContextInjectionOutline16 size={14}/>}
      title={tx('agent:agent-status.context-injection')} open={expanded} expandable expandOnRowClick keepContentWhenOpen
      onToggle={() => setExpanded(value => !value)}
      collapsedContent={<>
        <span className={`${blockCss.separator} opacity-60`} aria-hidden/>
        <span className="min-w-0 truncate">{child ? /* i18n-raw: context contribution id */ 'subagent-settled' : source === 'job' ? /* i18n-raw: context contribution id */ 'tool-jobs' : name}</span>
        {summary && <><span className={blockCss.separator} aria-hidden/><span className={blockCss.summary}>{summary}</span></>}
      </>}>
      <div data-injection-body className={`${blockCss.injection} ${blockCss.code} whitespace-pre-wrap`}><div className="text-tool-foreground">{body}</div></div>
    </DisclosureRow>
  </div>;
  if (inbound) return <div className="min-w-0" data-inbound-source={source} data-inbound-trigger={inbound.trigger} data-inbound-delivery={delivery}>
    <TurnTrigger title={child?.title ?? (source === 'job' ? tx('inbound:jobUpdate') : tx('inbound:started', { source: name }))} icon={icon} time={time}>
      {!child && inbound.trigger === 'actionable' && <div>{triggerLabel(tx, inbound.trigger)}</div>}
      {body}
    </TurnTrigger>
  </div>;
  return <div className="min-w-0 text-muted-foreground" data-inbound-source={source}>
    <DisclosureRow icon={icon} title={name}
      open={expanded} expandable expandOnRowClick keepContentWhenOpen onToggle={() => setExpanded(value => !value)}
      collapsedContent={preview && <><span className={blockCss.separator}/><span className={toolCss.summary}>{preview}</span></>}>
      {children}
    </DisclosureRow>
  </div>;
}

export function PeerMessage({ peer, messageId, preview, inbound, time, children }: {
  peer: RuntimeClientPeer; inbound?: Receipt; time?: string | null; messageId?: string | null; preview?: string; children: ReactNode;
}) {
  const tx = useTranslation();
  const label = tx('inbound:accepted') + ' · ' + peer.name;
  return <InboundDisclosure source="session" inbound={inbound} time={time} label={label} preview={preview}>
    <div className={blockCss.panel}>
      {children}
      <div className={blockCss.detail}><PeerId value={peer.session_id}/></div>
      <PeerActions messageId={messageId} peer={peer}/>
    </div>
  </InboundDisclosure>;
}

export function InboundMessage({ message, inbound, label: sourceName }: { label?: string; message: Extract<MessageBlock, { role: 'user' }>; inbound?: Receipt }) {
  const tx = useTranslation(), scope = useSubagents();
  const notice = backgroundNotice(message);
  const label = sourceLabel(tx, message, inbound?.trigger);
  if (notice) {
    const command = notice.tool === 'bash' && notice.output.match(/^Command: (.+)/)?.[1];
    const state = command && notice.state === 'succeeded' ? '' : jobStateLabel(tx, notice.state);
    const preview = [notice.tool, state, command].filter(Boolean).join(state ? ' · ' : ' ');
    return <InboundDisclosure source="job" inbound={inbound} time={message.timestamp} label={inbound ? label : tx('common:activity.background-ended')}
      preview={preview}>
      {inbound ? <Content messageId={message.id} blocks={message.content}/>
        : <><JobResultDetails items={[notice]}/><Content messageId={message.id} blocks={message.content.slice(1)} markdown/></>}
    </InboundDisclosure>;
  }
  const agentId = typeof message.source === 'object' && 'agent' in message.source ? message.source.agent.agent_id : undefined;
  const agent = scope?.agents.find(agent => agent.agent_id === agentId);
  const title = sourceName ?? (agentId ? tx('common:subagents.message', { name: agent ? agentName(agent) : agentId }) : label);
  const text = message.content.flatMap(block => block.type === 'text' ? [block.text] : []).join('\n');
  if (typeof message.source === 'object' && 'session' in message.source) {
    return <PeerMessage inbound={inbound} time={message.timestamp} peer={message.source.session} messageId={message.id} preview={text}>
      <Content messageId={message.id} blocks={message.content} markdown/>
    </PeerMessage>;
  }
  return <InboundDisclosure source={agentId ? 'agent' : message.source === 'runtime' ? 'runtime' : 'context'} messageId={message.id} sender={agentId} label={title} inbound={inbound} time={message.timestamp} preview={text}>
    {inbound ? <Content messageId={message.id} blocks={message.content}/>
      : <div className={blockCss.panel}><Content messageId={message.id} blocks={message.content} markdown/></div>}
  </InboundDisclosure>;
}
