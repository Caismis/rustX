import { blockCss } from '../../presentation/agent/blockCss';
import {isPlainMessageKind} from '../../../../protocol/app-server/message-kind';
import { useState, type ReactNode } from 'react';
import type { RuntimeClientInboundReceipt, MessageBlock, RuntimeClientPeer } from '../../../../protocol/app-server/v106';
import { useTranslation } from '../../locale/react';
import { DisclosureRow } from '../../presentation/primitives/DisclosureRow';
import { IconAgentPresetOutline16, IconApiOutline14 } from '../../presentation/primitives/icons';
import { PeerActions, PeerId } from './PeerSession';
import { Content } from './Message';
import { useSubagents } from './subagent-context';
import { toolCss } from '../../presentation/agent/toolCss';
import { backgroundNotice } from '../../bindings/jobs';
import { JobResultDetails } from './JobResultDetails';
import { sourceLabel, triggerLabel } from '../../bindings/inbound-labels';
import { jobStateLabel } from '../../bindings/status-labels';

/** Chat styling only: a child's direct parent speaks through the ordinary user
 * seat. Canonical source and provider role remain unchanged. */
export const isUserBubble = (message: MessageBlock, parentAgentId?: string): message is Extract<MessageBlock, { role: 'user' }> => message.role === 'user' && isPlainMessageKind(message.kind)
  && (message.source === 'human' || parentAgentId !== undefined && typeof message.source === 'object' && 'agent' in message.source && message.source.agent.agent_id === parentAgentId);
type Receipt = RuntimeClientInboundReceipt | null;

export function InboundDisclosure({ source, label, inbound, preview, children }: {
  source: string; label?: string; inbound?: Receipt; preview?: string; children: ReactNode;
}) {
  const tx = useTranslation(), [expanded, setExpanded] = useState(false);
  const trigger = inbound && triggerLabel(tx, inbound.trigger);
  const name = label ?? (source === 'agent' ? tx('common:subagents.list')
    : source === 'runtime' || source === 'fleet' || source === 'external_system' ? tx(`agent:source.${source}`) : tx('agent:message.context'));
  const title = inbound?.followup ? tx('inbound:started', { source: name }) : name;
  const detail = trigger && trigger !== name ? trigger : undefined;
  return <div className="min-w-0 text-muted-foreground" data-inbound-source={source} data-inbound-trigger={inbound?.trigger} data-turn-trigger={inbound?.followup || undefined}>
    <DisclosureRow icon={source === 'job' ? <IconApiOutline14/> : <IconAgentPresetOutline16 size={14}/>} title={detail && !expanded ? `${title} · ${detail}` : title}
      open={expanded} expandable expandOnRowClick keepContentWhenOpen onToggle={() => setExpanded(value => !value)}
      collapsedContent={preview && <><span className={blockCss.separator}/><span className={toolCss.summary}>{preview}</span></>}>
      {detail && <div className={blockCss.detail}>{detail}</div>}
      {children}
    </DisclosureRow>
  </div>;
}

export function PeerMessage({ peer, messageId, preview, children }: {
  peer: RuntimeClientPeer; messageId?: string | null; preview?: string; children: ReactNode;
}) {
  const tx = useTranslation();
  const label = tx('inbound:accepted') + ' · ' + peer.name;
  return <InboundDisclosure source="session" label={label} preview={preview}>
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
  if (notice) return <InboundDisclosure source="job" inbound={inbound} label={inbound ? label : tx('common:activity.background-ended')}
    preview={`${notice.tool} · ${jobStateLabel(tx, notice.state)}`}>
    <JobResultDetails items={[notice]}/><Content messageId={message.id} blocks={message.content.slice(1)} markdown/>
  </InboundDisclosure>;
  const agentId = typeof message.source === 'object' && 'agent' in message.source ? message.source.agent.agent_id : undefined;
  const agent = scope?.agents.find(agent => agent.agent_id === agentId);
  const title = sourceName ?? (agentId ? tx('common:subagents.message', { name: agent?.title ?? agentId }) : label);
  const text = message.content.flatMap(block => block.type === 'text' ? [block.text] : []).join('\n');
  if (typeof message.source === 'object' && 'session' in message.source) {
    return <PeerMessage peer={message.source.session} messageId={message.id} preview={text}>
      <Content messageId={message.id} blocks={message.content} markdown/>
    </PeerMessage>;
  }
  return <InboundDisclosure source={agentId ? 'agent' : 'context'} label={title} inbound={inbound} preview={text}>
    <div className={blockCss.panel}><Content messageId={message.id} blocks={message.content} markdown/></div>
  </InboundDisclosure>;
}
