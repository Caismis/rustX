import { useToolInspection } from './tool-inspection';
import { useTranslation } from '../../locale/react';
import type { ForegroundToolExecution } from '../../../../protocol/app-server/v90';
import { useToolInput } from './tool-source';
import { readImageName, toolCard } from '../../bindings/tools';
import { askUserRecord, askUserRow } from '../../bindings/ask-user';
import { questionPanelKey, useQuestionPanels } from './QuestionPanels';
import { AgentConversationContext } from './subagent-context';
import { QuestionRow } from '../../presentation/agent/QuestionRow';
import { PresentRow } from '../../presentation/agent/PresentRow';
import { presentRow } from '../../bindings/present';
import { recordedToolDetails } from '../../bindings/recorded-tool-details';
import { IconChecklistOutline14 } from '../../presentation/primitives/icons';
import { ToolCard } from '../../presentation/agent/ToolCard';
import { FileLinks } from '../../presentation/markdown/FileLinks';
import { ToolArtifacts } from '../components/Artifact';
import { DomainActivity, domainActivity } from './DomainActivity';
import { GoalActivity, goalActivityLabel } from './GoalActivity';
import { createContext, useContext, type ContextType } from 'react';
import { canonicalLocatorKey } from '../../../../protocol/app-server/content-identity';
import { CODE_MODE_TOOL_ID } from '../../../../protocol/app-server/code-mode';
import { CodeModeTool } from './CodeModeTool';
export type ToolDisclosureChoice = 'open' | 'closed' | 'automatic';

/** One conversation presentation owns disclosure across process-group reparenting. */
export const ToolDisclosureContext = createContext<{
  scope: string;
  choice: (key: string) => ToolDisclosureChoice | undefined;
  toggle: (key: string) => void;
  openOnFailure: (key: string) => void;
} | undefined>(undefined);
export function Tool({ tool: original, messageId }: { tool: ForegroundToolExecution; messageId?: string }) {
  const disclosure = useContext(ToolDisclosureContext), locator = original.occurrence.locator;
  const message = messageId ?? original.message_id ?? (locator.type === 'by_message_id' ? locator.message_id : undefined);
  const key = JSON.stringify([disclosure?.scope, message === undefined ? ['locator', canonicalLocatorKey(locator)] : ['message', message], original.block_index]);
  const choice = disclosure?.choice(key);
  if (original.tool_id === CODE_MODE_TOOL_ID) return <CodeModeTool tool={original}
    disclosure={disclosure && { choice, toggle: () => disclosure.toggle(key), openOnFailure: () => disclosure.openOnFailure(key) }}/>;
  return <OtherTool original={original} open={choice === 'open'} disclosure={disclosure} disclosureKey={key}/>;
}

function OtherTool({ original, open, disclosure, disclosureKey: key }: {
  original: ForegroundToolExecution;
  open: boolean;
  disclosure: ContextType<typeof ToolDisclosureContext>;
  disclosureKey: string;
}) {
  const panels = useQuestionPanels(), agent = useContext(AgentConversationContext);
  const input = useToolInput(original, { initiallyExpanded: open }), tool = input.tool;
  const tx = useTranslation(), inspect = useToolInspection(tool), openFile = useContext(FileLinks);
  if (domainActivity(tool)) return <DomainActivity tool={tool}/>;
  const question = tool.tool_id === 'tool-ask-user' ? askUserRow(tool) : undefined;
  if (question) {
    const panelKey = questionPanelKey(agent?.child_conversation_id ?? panels?.conversation, 'call', tool.call_id ?? '');
    const record = question.verdict === 'answered' ? askUserRecord(tool) : undefined;
    const panelAction = record && panels ? { label: tx('tools:ask.review'), open: () => panels.show(key, record) }
      : question.verdict === 'waiting' && panels?.canReveal(panelKey) ? { label: tx('tools:ask.reopen'), open: () => { panels.reveal(panelKey); } } : undefined;
    return <QuestionRow inspect={inspect} row={question} panelAction={panelAction} disclosure={disclosure ? { open, toggle: () => { if (!open) input.expand(); disclosure.toggle(key); } } : undefined}/>;
  }
  // Lifecycle only: delivery cards render from the committed Tool message.
  if (tool.tool_id === 'tool-present') return <PresentRow inspect={inspect} row={presentRow(tool)}/>;
  const goal = goalActivityLabel(tx, tool);
  if (goal !== undefined) return <GoalActivity inspect={inspect} tool={tool} label={goal}/>;
  const body = tool.committed_result ?? (tool.state.type === 'settled' ? tool.state.result : undefined);
  const view = toolCard(tool);
  const details = view.state === 'success' && body?.status.type === 'success' ? recordedToolDetails(tool.tool_id, body.content, tx) : undefined;
  const readImage = view.variant === 'image';
  const imageName = readImageName(view.path);
  const title = readImage ? tx('tools:tool-card.read-image') : tool.tool_id === 'tool-todo' ? tx('tools:todo.title') : view.title;
  const fileTool = view.variant === 'image' || view.variant === 'read' || view.variant === 'write' || view.variant === 'edit';
  const openPath = fileTool && openFile && view.path && !['failure', 'cancelled', 'uncertain'].includes(view.state)
    ? () => openFile(view.filePathLine !== undefined ? { path: view.path!, line: view.filePathLine } : { path: view.path! })
    : undefined;
  const summary = readImage && view.path === view.summary ? imageName ?? view.summary : view.summary;
  return <ToolCard disclosure={disclosure ? { open, toggle: () => { if (!open) input.expand(); disclosure.toggle(key); } } : undefined}
    onExpand={input.expand} onOpenPath={openPath}
    body={input.pending ? <p role="status">{tx('common:activity.loading')}</p> : input.error ? <p role="alert">{input.error} <button type="button" onClick={input.retry}>{tx('agent:message.retry-tool')}</button></p> : undefined}
    inspect={inspect}
    tool={{ ...view, title, ...(tool.tool_id === 'tool-todo' ? { icon: <IconChecklistOutline14/> } : {}),
      details, summary: details?.summary ?? details?.empty ?? summary,
      artifacts: body ? <ToolArtifacts result={body} imageName={view.imageResult ? imageName ?? title : undefined}/> : undefined }}/>;
}
