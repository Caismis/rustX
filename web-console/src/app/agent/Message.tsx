import {isPlainMessageKind} from '../../../../protocol/app-server/message-kind';
import { isContextInjection } from '../../bindings/agent-status';
import { blockCss } from '../../presentation/agent/blockCss';
import { InboundMessage, isUserBubble } from './InboundMessage';
import { AgentConversationContext } from './subagent-context';
import { useConversationPreferences } from '../conversation-preferences';
import { useTranslation } from '../../locale/react';
import type { RuntimeClientTranscriptEntry, MessageBlock, UserContentBlock, AssistantContentBlock, InFlightBlock } from '../../../../protocol/app-server/v103';
import { AssistantMarkdown } from '../../presentation/markdown/AssistantMarkdown';
import { Artifact } from '../components/Artifact';
import { UserMessage, AssistantMessage, MessageFile } from '../../presentation/agent/Message';
import { Reasoning } from '../../presentation/agent/Reasoning';
import { Tool } from './Tool';
import { CanonicalTool } from './CanonicalTool';
import type { ForegroundToolExecution } from '../../../../protocol/app-server/v103';
import { Fragment, useContext, type ReactNode } from 'react';
import { messageContentBinding, useContentSource } from './ObservationSource';
import { SourceContent } from './SourceContent';

export function Content({ blocks, messageId, markdown = false, streaming = false, aborted = false, tools = [], reasoningHidden = false, include, messageAttachments = false }: { aborted?: boolean; messageId?: string; reasoningHidden?: boolean; tools?: ForegroundToolExecution[]; markdown?: boolean; streaming?: boolean; blocks: (UserContentBlock | AssistantContentBlock | InFlightBlock)[]; include?: readonly number[]; messageAttachments?: boolean }) {
  const [preferences] = useConversationPreferences();
  const tx = useTranslation();
  return blocks.map((block, index) => {
    const blockIndex = 'block_index' in block ? block.block_index : index;
    if (include && !include.includes(blockIndex)) return null;
    if (block.type === 'text') return <MessageText key={blockIndex} messageId={messageId} index={blockIndex} text={block.text} markdown={markdown} streaming={streaming} aborted={aborted}/>;
    if (block.type === 'runtime_archive') return <MessageText key={blockIndex} messageId={messageId} index={blockIndex} text={block.text} markdown={false} streaming={false} renderText={text => <span className={`${blockCss.detail} block wrap-anywhere whitespace-pre-wrap text-muted-foreground`}><span className="block font-medium">{tx('agent:message.runtime-archive')}</span>{text}</span>}/>;
    if (block.type === 'uploaded_file') return <MessageFile key={`${block.batch_id}/${block.name}/${index}`} name={block.name}/>;
    if (block.type === 'image' || block.type === 'file') return <Artifact key={block.artifact_id} id={block.artifact_id} image={block.type === 'image'} mimeType={block.type === 'file' ? block.mime_type ?? undefined : undefined} name={(block.type === 'image' ? block.alt : block.name) ?? undefined} messageAttachment={messageAttachments}/>;
    if (block.type === 'reasoning') return <MessageText key={blockIndex} messageId={messageId} index={blockIndex} text={block.text ?? ''} markdown={markdown} streaming={streaming} aborted={aborted} renderText={text => <Reasoning text={text} running={streaming} hidden={reasoningHidden} preview={streaming || preferences.transcriptMode !== 'compact'}/>}/>;
    if (block.type === 'refusal') return <MessageText key={blockIndex} messageId={messageId} index={blockIndex} text={block.text} markdown={markdown} streaming={streaming} aborted={aborted} renderText={text => <p className={`${blockCss.prose} m-0 wrap-anywhere whitespace-pre-wrap`}>{text}</p>}/>;
    if (block.type === 'tool_call') {
      if (aborted) return <p className={`${blockCss.detail} m-0 wrap-anywhere text-muted-foreground`} key={blockIndex}>{tx('agent:message.tool-proposed', { name: block.name })}</p>;
      const indexInMessage='block_index' in block?block.block_index:index;
      const id = 'block_index' in block ? block.call_id : block.id;
      const tool = tools.find(tool => tool.block_index === indexInMessage && (id==null||tool.call_id==null||tool.call_id===id) && (block.tool_id==null||tool.tool_id==null||tool.tool_id===block.tool_id));
      return tool ? <Tool key={indexInMessage} tool={tool} messageId={messageId}/> : messageId && !streaming ? <CanonicalTool key={indexInMessage} messageId={messageId} blockIndex={indexInMessage} name={block.name}/> : null;
    }
    return null;
  });
}

function UserMessageContent({ message, label, actions, editor }: { message: Extract<MessageBlock, { role: 'user' }>; label: string; actions?: ReactNode; editor?: ReactNode }) {
  const { presentation } = useContentSource();
  const attachments: number[] = [], text: number[] = [];
  message.content.forEach((block, index) => {
    if (block.type !== 'text' && block.type !== 'runtime_archive') attachments.push(index);
    else if (block.text !== '' || (messageContentBinding(presentation, message.id, index)?.content_ref.readable_end ?? 0) > 0) text.push(index);
  });
  return <UserMessage label={label} actions={actions} attachments={attachments.length > 0 ? <Content messageId={message.id} blocks={message.content} include={attachments} messageAttachments/> : undefined}>
    {editor ?? (text.length > 0 ? text.map((index, position) => <Fragment key={index}>{position > 0 && '\n\n'}<Content messageId={message.id} blocks={message.content} include={[index]}/></Fragment>) : undefined)}
  </UserMessage>;
}
function MessageText({ messageId, index, text, markdown, streaming, aborted, renderText }: { messageId?: string; index: number; text: string; markdown: boolean; streaming: boolean; aborted?: boolean; renderText?: (text: string) => ReactNode }) {
  const { source, read, presentation } = useContentSource(), binding = messageId ? messageContentBinding(presentation, messageId, index) : undefined;
  const render = renderText ?? ((value: string) => markdown ? <AssistantMarkdown text={value} streaming={streaming}/> : <span>{value}</span>);
  const deferred = binding && (binding.deferred || new TextEncoder().encode(text).length !== binding.content_ref.readable_end);
  return <SourceContent bindings={binding ? [{ ...binding, deferred: !!deferred }] : []} owned={source?.owned ?? (() => false)} read={source ? read : undefined} presentationOwner={presentation?.owner} aborted={aborted} inlineText={deferred ? undefined : text} fallback={render(text)}>{render}</SourceContent>;
}
export function Message({ message, inbound, tools = [], actions, editor, streaming = false, stopped = false, blocks, reasoningHidden = false, include }: { inbound?: RuntimeClientTranscriptEntry['inbound']; reasoningHidden?: boolean; message: MessageBlock; tools?: ForegroundToolExecution[]; actions?: ReactNode; editor?: ReactNode; streaming?: boolean; stopped?: boolean; blocks?: (AssistantContentBlock | InFlightBlock)[]; include?: readonly number[] }) {
  const tx = useTranslation(), receiver = useContext(AgentConversationContext);
  // Results belong to the native call projection; Context injections are
  // Harness hidden rows, whose content Trace keeps.
  if (message.role === 'tool' || isContextInjection(message)) return null;
  if (message.role === 'user' && !isPlainMessageKind(message.kind) && !('goal_continuation' in message.kind)) return <details className={blockCss.detail}><summary className={`${blockCss.rowText} text-muted-foreground cursor-pointer`}>{tx('agent:message.context')}{' '}{Object.keys(message.kind)[0]}</summary><Content messageId={message.id} blocks={message.content} markdown/></details>;
  if (message.role === 'user' && message.source !== 'human' && inbound && isUserBubble(message, receiver?.parent_agent_id)) {
    return <article aria-label={tx('common:subagents.parent-message')}>
      <InboundMessage message={message} inbound={inbound} label={tx('inbound:parent')}/>
      {actions}
    </article>;
  }
  if (message.role === 'user' && !isUserBubble(message, receiver?.parent_agent_id)) return <InboundMessage message={message} inbound={inbound}/>;
  return message.role === 'user' ? <UserMessageContent message={message} label={tx(message.source === 'human' ? 'agent:message.your-message' : 'common:subagents.parent-message')} actions={actions} editor={editor}/>
    : <AssistantMessage label={tx(stopped ? 'agent:message.incomplete-response' : streaming ? 'agent:agent-transcript.streaming-response' : 'agent:message.assistant-response')} stopped={stopped ? tx('agent:turn-process.stopped') : undefined} actions={actions}><Content messageId={message.id} blocks={blocks ?? message.content} markdown tools={tools} streaming={streaming} aborted={message.aborted} reasoningHidden={reasoningHidden} include={include}/></AssistantMessage>;
}
