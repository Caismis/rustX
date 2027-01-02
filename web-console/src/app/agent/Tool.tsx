import { useToolInspection } from './tool-inspection';
import { useTranslation } from '../../locale/react';
import type { ForegroundToolExecution } from '../../../../protocol/app-server/v110';
import { OriginalViewer } from './OriginalViewer';
import { useToolInput } from './tool-source';
import { ToolPresentation } from './ToolPresentation';
import { createContext, useContext, type ContextType } from 'react';
import { canonicalLocatorKey } from '../../../../protocol/app-server/content-identity';
import { CODE_MODE_TOOL_ID } from '../../../../protocol/app-server/code-mode';
import { CodeModeTool } from './CodeModeTool';
export type ToolDisclosureChoice = 'open' | 'closed' | 'automatic';

/** One conversation presentation owns disclosure across process-group reparenting. */
export const ToolDisclosureContext = createContext<{
  scope: string;
  searchHit?: import('../../../../protocol/app-server/v110').MessageSearchHit;
  choice: (key: string) => ToolDisclosureChoice | undefined;
  toggle: (key: string) => void;
  openOnFailure: (key: string) => void;
} | undefined>(undefined);
export function Tool({ tool: original, messageId }: { tool: ForegroundToolExecution; messageId?: string }) {
  const disclosure = useContext(ToolDisclosureContext), locator = original.occurrence.locator;
  const message = messageId ?? original.message_id ?? (locator.type === 'by_message_id' ? locator.message_id : undefined);
  const key = JSON.stringify([disclosure?.scope, message === undefined ? ['locator', canonicalLocatorKey(locator)] : ['message', message], original.block_index]);
  const choice = disclosure?.choice(key);
  const hit = disclosure?.searchHit;
  const matched = hit && hit.anchor_message_id === message && hit.tool_occurrence === original.block_index;
  const body = original.tool_id === CODE_MODE_TOOL_ID ? <CodeModeTool tool={original} revealSource={matched}
    disclosure={disclosure && { choice, toggle: () => disclosure.toggle(key), openOnFailure: () => disclosure.openOnFailure(key) }}/>
    : <OtherTool original={original} open={choice === 'open'} disclosure={disclosure} disclosureKey={key}/>;
  return matched
    ? <div data-chat-anchor-key={JSON.stringify(['tool', message, original.block_index])}>{body}</div> : body;
}

function OtherTool({ original, open, disclosure, disclosureKey: key }: {
  original: ForegroundToolExecution;
  open: boolean;
  disclosure: ContextType<typeof ToolDisclosureContext>;
  disclosureKey: string;
}) {
  const input = useToolInput(original, { initiallyExpanded: open }), tool = input.tool;
  const tx = useTranslation(), inspect = useToolInspection(tool);
  return <ToolPresentation occurrence={original.occurrence} tool={tool} panelId={key} inspect={inspect} onExpand={input.expand}
    disclosure={disclosure ? { open, toggle: () => { if (!open) input.expand(); disclosure.toggle(key); } } : undefined}
    placeholder={input.original ? <OriginalViewer source={input.original} owned={input.owned}/> : input.pending ? <p role="status">{tx('common:activity.loading')}</p> : input.error ? <p role="alert">{input.error} <button type="button" onClick={input.retry}>{tx('agent:message.retry-tool')}</button></p> : undefined}/>;
}
