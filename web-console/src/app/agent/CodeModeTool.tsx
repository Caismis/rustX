import { CollectionView, type CollectionPosition } from '../../client/trace-content';
import { OriginalViewer } from './OriginalViewer';
import { useState } from 'react';
import { codeModeDomain, codeModeSource } from '../../../../protocol/app-server/code-mode';
import { toolCard } from '../../bindings/tools';
import { useTranslation } from '../../locale/react';
import { ToolCard } from '../../presentation/agent/ToolCard';
import { CodeBlock } from '../../presentation/markdown/CodeBlock';
import { ToolArtifacts } from '../components/Artifact';
import { CodeModeChildren, useCodeModeRun } from './CodeModeChildren';
import { observationSourceIdentity, useObservationSource } from './ObservationSource';
import type { ForegroundToolExecution } from '../../../../protocol/app-server/v94';
import { codeModeReader, useToolInput } from './tool-source';
import { useCodeModeRead } from './useCodeModeRead';
import { useToolInspection } from './tool-inspection';
import type { ToolDisclosureChoice } from './Tool';

export function CodeModeTool({ tool: projected, disclosure }: {
  tool: ForegroundToolExecution;
  disclosure?: { choice: ToolDisclosureChoice | undefined; toggle: () => void; openOnFailure: () => void };
}) {
  const tx = useTranslation(), source = useObservationSource();
  const [localChoice, setLocalChoice] = useState<ToolDisclosureChoice>();
  const choice = disclosure?.choice ?? localChoice;
  const open = choice === 'open' || choice === 'automatic';
  const ready = source !== undefined && source.owned() && projected.assembly_complete;
  const revision = ready ? source.cut()?.source_cut?.read.journal
    ?? ('historyCut' in source ? source.historyCut?.read.journal : undefined) : undefined;
  const domain = codeModeDomain(projected.occurrence);
  const identity = JSON.stringify([observationSourceIdentity(source), domain]);
  const needsSettlement = projected.state.type === 'assembled' && projected.committed_result == null
    && projected.occurrence.locator.type === 'by_ledger_position';
  const shouldRead = ready && (needsSettlement || (open && projected.committed_result_deferred));
  const reader = ready ? codeModeReader(source, projected) : undefined;
  const [page, move] = useState<{ identity: string; position: CollectionPosition }>();
  const position = page?.identity === identity ? page.position : undefined;
  const resolved = useCodeModeRead<{ tool: ForegroundToolExecution; view: CollectionView }>(JSON.stringify([identity, position]), shouldRead ? JSON.stringify([revision, open]) : undefined, async active => {
    if (!reader || !source) return;
    try {
      const view = new CollectionView(position ? [position] : []);
      const tool = await reader.occurrence(open, () => active() && source.owned(), view);
      return { tool, view };
    } catch {
      return undefined;
    }
  });
  const tool = (shouldRead ? resolved?.tool : undefined) ?? projected;
  const collection = shouldRead && open ? resolved?.view : undefined;
  const result = tool.committed_result ?? (tool.state.type === 'settled' ? tool.state.result : undefined);
  const view = toolCard(tool);
  const run = useCodeModeRun({ identity, revision: revision == null ? undefined : String(revision), children: open,
    inline: tool.code_mode, read: reader });
  const control = run.value?.control ?? tool.code_mode?.control_failure;
  const total = run.value?.total ?? tool.code_mode?.total;
  const failed = control != null || view.state === 'failure' || view.state === 'uncertain';
  const input = useToolInput(projected, { initiallyExpanded: choice === 'open', automaticallyExpanded: choice === 'automatic' });
  const inspect = useToolInspection(input.tool);
  if (failed && choice === undefined) setLocalChoice('automatic');
  // Use the provisional choice for reads, then remember it when the open body mounts.
  const commitAutomatic = disclosure && disclosure.choice === undefined && choice === 'automatic' ? (body: HTMLDivElement | null) => {
    if (!body) return;
    disclosure.openOnFailure();
    setLocalChoice(undefined);
  } : undefined;
  const code = codeModeSource(input.tool.state.arguments || tool.state.arguments);
  const progress = tool.state.type === 'running' ? tool.state.progress?.message : undefined;
  const status = control ? tx('tools:code-mode.control-failed')
    : progress === 'Waiting for a tool' ? tx('tools:code-mode.waiting')
    : progress === 'Resuming script' ? tx('tools:code-mode.resuming')
    : tx(`common:state.${view.state}`);
  const summary = [status, total == null ? undefined : tx('tools:code-mode.count', { count: total }),
    result?.duration_ms == null ? undefined : tx('tools:code-mode.duration', { duration: result.duration_ms })].filter(Boolean).join(' · ');
  return <ToolCard inspect={inspect} disclosure={{ open, toggle: () => {
    if (!open || choice === 'automatic') input.expand();
    if (disclosure) disclosure.toggle();
    else setLocalChoice(open ? 'closed' : 'open');
  } }} tool={{ ...view, variant: 'code', title: tx('tools:code-mode.title'), summary, state: control ? 'failure' : view.state,
    artifacts: result ? <ToolArtifacts result={result}/> : undefined }} body={<div ref={commitAutomatic} className="flex flex-col gap-3">
      {input.original ? <OriginalViewer source={input.original} owned={input.owned}/> : input.pending ? <p role="status">{tx('common:activity.loading')}</p> : input.error ? <p role="alert">{input.error} <button type="button" onClick={input.retry}>{tx('agent:message.retry-tool')}</button></p>
        : typeof code === 'string' ? <CodeBlock code={code} lang="javascript" copyLabel={tx('tools:tool-card.copy')} copiedLabel={tx('tools:tool-card.copied')}/>
          : <p>{tx('tools:code-mode.source-unavailable')}</p>}
      {(ready || tool.code_mode) && <CodeModeChildren run={run} parent={tool.occurrence} messageId={tool.message_id}/>}
      {!progress && view.output && <pre className="whitespace-pre-wrap break-words">{view.output}</pre>}
      {collection?.originals.map((original, index) => <OriginalViewer key={index} source={original} owned={input.owned}/>)}
      {collection?.pages.map(({domain, total, offset, next}) => <div key={domain}>
        {offset > 0 && <button type="button" onClick={() => move({identity, position: {domain, total, offset: 0}})}>↤</button>}
        {offset} / {total}
        {next !== undefined && <button type="button" onClick={() => move({identity, position: {domain, total, offset: next}})}>→</button>}
      </div>)}
      {tool.committed_result_deferred && !view.output && <p>{tx('tools:code-mode.details-unavailable')}</p>}
      {control && <p role="alert" className="whitespace-pre-wrap break-words">{control}</p>}
    </div>}/>;
}
