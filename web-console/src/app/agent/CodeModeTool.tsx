import { CollectionView, type CollectionPosition } from '../../client/trace-content';
import { OriginalViewer } from './OriginalViewer';
import { useState } from 'react';
import { codeModeDomain, codeModeSource } from '../../../../protocol/app-server/code-mode';
import { toolCard } from '../../bindings/tools';
import { useTranslation } from '../../locale/react';
import { Button } from '../../components/ui/button';
import { blockCss } from '../../presentation/agent/blockCss';
import { toolCss } from '../../presentation/agent/toolCss';
import { DisclosureRow } from '../../presentation/primitives/DisclosureRow';
import { IconCodeOutline16, IconWrapLinesOutline16 } from '../../presentation/primitives/icons';
import { programActivity } from '../../bindings/step-groups';
import { stepIcons } from '../../presentation/agent/StepGroup';
import { CopyMessage } from './TurnTail';
import { CodeModeStatus } from './CodeModeStatus';
import { ToolInspectionButton } from '../../presentation/agent/ToolCard';
import { CodeBlock } from '../../presentation/markdown/CodeBlock';
import { ToolArtifacts } from '../components/Artifact';
import { CreatedScriptTasks } from '../scheduler/CreatedTasks';
import { CodeModeChildren, useCodeModeRun } from './CodeModeChildren';
import { observationSourceIdentity, useObservationSource } from './ObservationSource';
import type { ForegroundToolExecution } from '../../../../protocol/app-server/v106';
import { codeModeReader, useToolInput } from './tool-source';
import { useCodeModeRead } from './useCodeModeRead';
import { useToolInspection } from './tool-inspection';
import type { ToolDisclosureChoice } from './Tool';

export function CodeModeTool({ tool: projected, disclosure }: {
  tool: ForegroundToolExecution;
  disclosure?: { choice: ToolDisclosureChoice | undefined; toggle: () => void; openOnFailure: () => void };
}) {
  const tx = useTranslation(), source = useObservationSource();
  const [wrap, setWrap] = useState(true);
  const [sourceChoice, setSourceChoice] = useState<boolean>();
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
  const shouldRead = ready && (needsSettlement || projected.committed_result_deferred);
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
  const run = useCodeModeRun({ identity, revision: revision == null ? undefined : String(revision), children: open,
    inline: tool.code_mode, read: reader });
  const rows = run.value?.rows.length ? run.value.rows : tool.code_mode?.children ?? [];
  const header = result?.content?.[0];
  const covered = header?.type === 'json' && header.value.native_receipts && !header.value.omitted &&
    Object.entries(header.value.native_receipts).every(([sequence, receipt]) => rows.some(row =>
      row.sequence === Number(sequence) && row.tool_id?.startsWith('tool-agent__') &&
      row.tool_id === receipt?.tool_id && row.arguments != null && row.result?.status.type === 'success'));
  const output = covered && result ? { ...result, content: result.content?.slice(1) } : result;
  const view = toolCard(output ? { ...tool, committed_result: output, state: { type: 'settled', arguments: tool.state.arguments, result: output } } : tool);
  const control = run.value?.control ?? tool.code_mode?.control_failure;
  const total = run.value?.total ?? tool.code_mode?.total;
  const failed = control != null || view.state === 'failure' || view.state === 'uncertain';
  const input = useToolInput(projected, { initiallyExpanded: choice === 'open', automaticallyExpanded: choice === 'automatic' });
  const inspect = useToolInspection(input.tool);
  if (failed && choice === undefined) setLocalChoice('automatic');
  const commitAutomatic = disclosure && disclosure.choice === undefined && choice === 'automatic' ? (body: HTMLDivElement | null) => {
    if (!body) return;
    disclosure.openOnFailure();
    setLocalChoice(undefined);
  } : undefined;
  const code = codeModeSource(input.tool.state.arguments || tool.state.arguments);
  const progress = !result && tool.state.type === 'running' ? tool.state.progress?.message : undefined;
  const status = control != null ? tx('tools:code-mode.control-failed')
    : progress === 'Waiting for a tool' ? tx('tools:code-mode.waiting')
    : progress === 'Resuming script' ? tx('tools:code-mode.resuming')
    : result?.status.type === 'denied' ? tx('tools:code-mode.denied')
    : result?.status.type === 'timed_out' ? tx('tools:code-mode.timed-out')
    : tx(`common:state.${view.state}`);
  const toggle = () => {
    if (!open || choice === 'automatic') input.expand();
    if (disclosure) disclosure.toggle();
    else setLocalChoice(open ? 'closed' : 'open');
  };
  const copy = { copyLabel: tx('tools:tool-card.copy'), copiedLabel: tx('tools:tool-card.copied') };
  const activity = programActivity(rows, total ?? 0);
  const wrapLabel = tx('artifacts:artifact-preview.wrap-lines');
  const description = result?.status.type === 'denied' ? undefined : code?.trimStart().match(/^\/\/(?![ \t]*@options:)([^\r\n]+)/)?.[1].trim();
  const title = !total && description ? description : tx(`tools:code-mode.${activity}`);
  const showState = failed || view.state === 'cancelled';
  const sourceOpen = sourceChoice ?? failed;
  return <div data-tool-call-id={view.id} data-tool-renderer="code" data-tool-name={tool.name}>
    <DisclosureRow icon={activity === 'tools' ? <IconCodeOutline16 size={14}/> : stepIcons[activity]} title={title}
      open={open} expandable expandOnRowClick keepContentWhenOpen onToggle={toggle}
      running={control == null && view.state === 'running' && progress !== 'Waiting for a tool'}
      collapsedContent={<>
        {total != null && total > 1 && <span className="ml-[5px] flex-none tabular-nums opacity-75">×{total}</span>}
        {!!total && description && <><span className={blockCss.separator} data-shimmer-decoration aria-hidden/>
          <span className="min-w-0 truncate">{description}</span></>}
        <span className="sr-only">{tx('tools:code-mode.title')}</span>
        {showState && <span className={blockCss.separator} data-shimmer-decoration aria-hidden/>}
        <span className={showState ? 'flex-none' : 'sr-only'}>
          <CodeModeStatus state={control != null ? 'failure' : view.state} label={status} duration={result?.duration_ms}/>
        </span>
      </>}>
      <div ref={commitAutomatic} className={`${toolCss.bodyWrap} mt-1 mb-0.5 ml-(--message-inset) gap-1 border-l border-border pl-2`}>
        <DisclosureRow icon={<IconCodeOutline16 size={14}/>} title={tx('tools:code-mode.source')}
          open={sourceOpen} expandable expandOnRowClick onToggle={() => setSourceChoice(!sourceOpen)}>
          {input.original ? <OriginalViewer source={input.original} owned={input.owned}/>
            : input.pending ? <p role="status">{tx('common:activity.loading')}</p>
            : input.error ? <p role="alert">{input.error} <Button size="xs" variant="ghost" onClick={input.retry}>{tx('agent:message.retry-tool')}</Button></p>
            : typeof code === 'string' ? <div className={toolCss.bodyScroll}>
              <CodeBlock code={code} lang="javascript" {...copy} className={wrap ? undefined : '[&_pre]:whitespace-pre!'}
                viewToggle={<button type="button" aria-pressed={wrap} title={wrapLabel} aria-label={wrapLabel}
                  className="cursor-pointer text-muted-foreground hover:text-foreground aria-pressed:text-foreground"
                  onClick={() => setWrap(!wrap)}><IconWrapLinesOutline16 size={14}/></button>}/>
            </div>
            : <p>{tx('tools:code-mode.source-unavailable')}</p>}
          {result && view.output && <div className={toolCss.ioCard}>
            <div className={toolCss.ioSection} data-io-section="">
              <span className={toolCss.ioLabel}>{tx('tools:tool-card.out')}</span>
              <div className="flex min-w-0 items-start gap-2">
                <pre data-error={failed || undefined} className={`${toolCss.ioText} m-0 flex-1 [font:inherit]`}>{view.output}</pre>
                <CopyMessage text={view.output}/>
              </div>
            </div>
          </div>}
          {collection?.originals.map((original, index) => <OriginalViewer key={index} source={original} owned={input.owned}/>)}
          {collection?.pages.map(({domain, total, offset, next}) => <div key={domain} className={`${blockCss.caption} flex items-center gap-2`}>
            {offset > 0 && <Button size="xs" variant="ghost" aria-label={tx('workspace:folder-browser.first')} onClick={() => move({identity, position: {domain, total, offset: 0}})}>↤</Button>}
            {offset} / {total}
            {next !== undefined && <Button size="xs" variant="ghost" aria-label={tx('common:activity.next-page')} onClick={() => move({identity, position: {domain, total, offset: next}})}>→</Button>}
          </div>)}
          {tool.committed_result_deferred && !view.output && <p>{tx('tools:code-mode.details-unavailable')}</p>}
          {control && <p role="alert" className={`${blockCss.result} whitespace-pre-wrap wrap-anywhere text-destructive-foreground`}>{control}</p>}
          {inspect && <ToolInspectionButton inspect={inspect}/>}
        </DisclosureRow>
        {result && <ToolArtifacts result={result}/>}
        {(ready || tool.code_mode) && <CodeModeChildren run={run} parent={tool.occurrence} messageId={tool.message_id}/>}
      </div>
    </DisclosureRow>
    <CreatedScriptTasks header={header} rows={rows}/>
  </div>;
}
