import { useEffect, useRef, useState } from 'react';
import { codeModeDomain, codeModeSource } from '../../../../protocol/app-server/code-mode';
import { toolCard } from '../../bindings/tools';
import { useTranslation } from '../../locale/react';
import { ToolCard } from '../../presentation/agent/ToolCard';
import { CodeBlock } from '../../presentation/markdown/CodeBlock';
import { ToolArtifacts } from '../components/Artifact';
import { CodeModeChildren, useCodeModeRun } from './CodeModeChildren';
import { observationSourceIdentity, useObservationSource } from './ObservationSource';
import type { ForegroundToolExecution } from '../../../../protocol/app-server/v88';
import { codeModeReader, readToolOccurrence, type useToolInput } from './tool-source';

export function CodeModeTool({ input, inspect, disclosure }: {
  input: ReturnType<typeof useToolInput>;
  inspect?: () => Promise<void>;
  disclosure?: { open: boolean; toggle: () => void };
}) {
  const tx = useTranslation(), source = useObservationSource(), projected = input.tool;
  const [localOpen, setOpen] = useState(false);
  const open = disclosure?.open ?? localOpen;
  const useDisclosure = disclosure?.toggle ?? (() => setOpen(value => !value));
  const seenChoice = useRef(false);
  const ready = source !== undefined && source.owned() && projected.assembly_complete;
  const revision = ready ? source.cut()?.source_cut?.read.journal
    ?? ('historyCut' in source ? source.historyCut?.read.journal : undefined) : undefined;
  const domain = codeModeDomain(projected.occurrence);
  const identity = JSON.stringify([observationSourceIdentity(source), domain]);
  const needsSettlement = projected.state.type === 'assembled' && projected.committed_result == null
    && projected.occurrence.locator.type === 'by_ledger_position';
  const shouldRead = ready && (needsSettlement || (open && projected.committed_result_deferred));
  const latest = useRef({ source, projected });
  latest.current = { source, projected };
  const [resolved, setResolved] = useState<{ identity: string; occurrence: ForegroundToolExecution }>();
  useEffect(() => {
    const { source: currentSource, projected: expected } = latest.current;
    if (!shouldRead || !currentSource) return;
    let active = true;
    void readToolOccurrence(currentSource, expected.occurrence.locator, expected.block_index, () => active && currentSource.owned(), currentSource.historyFrozen === true)
      .then(({ tool }) => { if (active) setResolved({ identity, occurrence: tool }); }).catch(() => {});
    return () => { active = false; };
  }, [identity, revision, shouldRead]);
  const tool = shouldRead && resolved?.identity === identity ? resolved.occurrence : projected;
  const result = tool.committed_result ?? (tool.state.type === 'settled' ? tool.state.result : undefined);
  const view = toolCard(tool);
  const run = useCodeModeRun({ identity, revision: revision == null ? undefined : String(revision), children: open,
    read: ready ? codeModeReader(source, projected) : undefined });
  const control = run.value?.control ?? tool.code_mode?.control_failure;
  const total = run.value?.total ?? tool.code_mode?.total;
  const failed = control != null || view.state === 'failure' || view.state === 'uncertain';
  useEffect(() => {
    if (!failed || seenChoice.current) return;
    seenChoice.current = true;
    if (!open) { input.expand(); useDisclosure(); }
  }, [failed, open, input.expand, useDisclosure]);
  const code = codeModeSource(projected.state.arguments || tool.state.arguments);
  const status = control ? tx('tools:code-mode.control-failed') : tx(`common:state.${view.state}`);
  const summary = [status, total == null ? undefined : tx('tools:code-mode.count', { count: total }),
    result?.duration_ms == null ? undefined : tx('tools:code-mode.duration', { duration: result.duration_ms })].filter(Boolean).join(' · ');
  return <ToolCard inspect={inspect} disclosure={{ open, toggle: () => {
    seenChoice.current = true;
    if (!open) input.expand();
    useDisclosure();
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
