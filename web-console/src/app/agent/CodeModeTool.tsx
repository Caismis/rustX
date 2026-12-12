import { useState } from 'react';
import { codeModeDomain, codeModeSource } from '../../../../protocol/app-server/code-mode';
import { toolCard } from '../../bindings/tools';
import { useTranslation } from '../../locale/react';
import { ToolCard } from '../../presentation/agent/ToolCard';
import { CodeBlock } from '../../presentation/markdown/CodeBlock';
import { ToolArtifacts } from '../components/Artifact';
import { CodeModeChildren, useCodeModeRun } from './CodeModeChildren';
import { observationSourceIdentity, useObservationSource } from './ObservationSource';
import type { ForegroundToolExecution } from '../../../../protocol/app-server/v89';
import { codeModeReader, readToolOccurrence, useToolInput } from './tool-source';
import { useCodeModeRead } from './useCodeModeRead';
import { useToolInspection } from './tool-inspection';

export function CodeModeTool({ tool: projected, disclosure }: {
  tool: ForegroundToolExecution;
  disclosure?: { open: boolean; toggle: () => void };
}) {
  const tx = useTranslation(), source = useObservationSource();
  const [localOpen, setOpen] = useState(false);
  const [choice, setChoice] = useState<'undecided' | 'automatic' | 'manual'>('undecided');
  const selectedOpen = disclosure?.open ?? localOpen;
  const open = selectedOpen || choice === 'automatic';
  const toggleDisclosure = disclosure?.toggle ?? (() => setOpen(value => !value));
  const ready = source !== undefined && source.owned() && projected.assembly_complete;
  const revision = ready ? source.cut()?.source_cut?.read.journal
    ?? ('historyCut' in source ? source.historyCut?.read.journal : undefined) : undefined;
  const domain = codeModeDomain(projected.occurrence);
  const identity = JSON.stringify([observationSourceIdentity(source), domain]);
  const needsSettlement = projected.state.type === 'assembled' && projected.committed_result == null
    && projected.occurrence.locator.type === 'by_ledger_position';
  const shouldRead = ready && (needsSettlement || (open && projected.committed_result_deferred));
  const resolved = useCodeModeRead(identity, shouldRead ? String(revision) : undefined, async active => {
    if (!source) return;
    try {
      const { tool } = await readToolOccurrence(source, projected.occurrence.locator, projected.block_index,
        () => active() && source.owned(), source.historyFrozen === true);
      return tool;
    } catch {
      return undefined;
    }
  });
  const tool = (shouldRead ? resolved : undefined) ?? projected;
  const result = tool.committed_result ?? (tool.state.type === 'settled' ? tool.state.result : undefined);
  const view = toolCard(tool);
  const run = useCodeModeRun({ identity, revision: revision == null ? undefined : String(revision), children: open,
    read: ready ? codeModeReader(source, projected) : undefined });
  const control = run.value?.control ?? tool.code_mode?.control_failure;
  const total = run.value?.total ?? tool.code_mode?.total;
  const failed = control != null || view.state === 'failure' || view.state === 'uncertain';
  const input = useToolInput(projected, { initiallyExpanded: selectedOpen, automaticallyExpanded: choice === 'automatic' });
  const inspect = useToolInspection(input.tool);
  // Remember the first failure even if a later observation replaces it.
  if (failed && choice === 'undecided') setChoice(selectedOpen ? 'manual' : 'automatic');
  const code = codeModeSource(input.tool.state.arguments || tool.state.arguments);
  const status = control ? tx('tools:code-mode.control-failed') : tx(`common:state.${view.state}`);
  const summary = [status, total == null ? undefined : tx('tools:code-mode.count', { count: total }),
    result?.duration_ms == null ? undefined : tx('tools:code-mode.duration', { duration: result.duration_ms })].filter(Boolean).join(' · ');
  return <ToolCard inspect={inspect} disclosure={{ open, toggle: () => {
    if (!open || choice === 'automatic') input.expand();
    setChoice('manual');
    if (choice !== 'automatic' || selectedOpen) toggleDisclosure();
  } }} tool={{ ...view, variant: 'code', title: tx('tools:code-mode.title'), summary, state: control ? 'failure' : view.state,
    artifacts: result ? <ToolArtifacts result={result}/> : undefined }} body={<div className="flex flex-col gap-3">
      {input.pending ? <p role="status">{tx('common:activity.loading')}</p> : input.error ? <p role="alert">{input.error} <button type="button" onClick={input.retry}>{tx('agent:message.retry-tool')}</button></p>
        : typeof code === 'string' ? <CodeBlock code={code} lang="javascript" copyLabel={tx('tools:tool-card.copy')} copiedLabel={tx('tools:tool-card.copied')}/>
          : <p>{tx('tools:code-mode.source-unavailable')}</p>}
      {ready && <CodeModeChildren run={run}/>}
      {view.output && <pre className="whitespace-pre-wrap break-words">{view.output}</pre>}
      {tool.committed_result_deferred && !view.output && <p>{tx('tools:code-mode.details-unavailable')}</p>}
      {control && <p role="alert" className="whitespace-pre-wrap break-words">{control}</p>}
    </div>}/>;
}
