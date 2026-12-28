import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Derived from pinned Harness; see PROVENANCE.md. */
import { useMemo, useState, type KeyboardEvent, type ReactNode } from 'react';
import { Button } from '../../components/ui/button';
import { blockCss } from './blockCss';
import { DisclosureRow } from '../primitives/DisclosureRow';
import { IconInspectOutline12, IconInfoOutline14, IconApiOutline14, IconBrowseOutline16, IconCodeOutline16, IconEditOutline16, IconGlobeOutline14, IconSearchOutline16, IconSparkle16 } from '../primitives/icons';
import { toolCss } from './toolCss';
import { TerminalBlock } from '../primitives/TerminalBlock';
import { DiffBlock, diffTotals, type DiffHunk } from '../primitives/DiffBlock';
import { ReadBlock } from '../primitives/ReadBlock';
import { SearchTextBlock } from '../primitives/SearchBlock';
import { CodeBlock } from '../markdown/CodeBlock';
import { ToolDetails, type ToolDetailsModel } from './ToolDetails';
import { ExitCodeBadge } from './ExitCodeBadge';
import { TextShimmer } from '../primitives/TextShimmer';

export interface ToolCardView {
  id?: string; nativeName?: string; identity?: 'call' | 'job'; title: string; summary: string; state: 'assembled' | 'running' | 'success' | 'failure' | 'cancelled' | 'uncertain' | 'starting' | 'cancelling' | 'publishing_terminal';
  variant: 'generic' | 'bash' | 'image' | 'read' | 'write' | 'edit' | 'search' | 'code' | 'web'; input?: string; output?: string;
  artifacts?: ReactNode; path?: string; filePathLine?: number; href?: string; imageResult?: boolean; exitCode?: number | null; truncated?: boolean; diffs?: DiffHunk[];
  background?: boolean; jobId?: string;
  launch?: { promoted: boolean; outputPath?: string; outputError?: string; truncated: boolean };
  jobStatus?: string; jobControls?: ReactNode;
  details?: ToolDetailsModel; icon?: ReactNode;
}
const icons = {
  image: IconBrowseOutline16,
  generic: IconSparkle16,
  bash: IconApiOutline14,
  read: IconBrowseOutline16,
  write: IconEditOutline16,
  edit: IconEditOutline16,
  search: IconSearchOutline16,
  code: IconCodeOutline16,
  web: IconGlobeOutline14,
};

function summaryLinkKeyDown(event: KeyboardEvent<HTMLElement>) {
  if (event.key === 'Enter' || event.key === ' ') event.stopPropagation();
}

/** One dispatch path, one native call. Expansion never changes lifecycle. */
export function ToolCard({ tool, children, inspect, onOpenAgent, onOpenPath, onExpand, body, disclosure }: { disclosure?: { open: boolean; toggle: () => void }; onExpand?: () => void; body?: ReactNode; tool: ToolCardView; children?: ReactNode; inspect?: () => Promise<void>; onOpenAgent?: (id: string) => void; onOpenPath?: () => void }) {
  const tx = useTranslation();
  const labels = { copy: tx('tools:tool-card.copy'), copied: tx('tools:tool-card.copied'), collapseAria: tx('tools:tool-card.collapse-output'), collapse: tx('tools:tool-card.collapse'), expandAria: (n: number) => tx('tools:tool-card.show-value-more-lines', { p0: n }), expand: (n: number) => tx('tools:tool-card.show-value-more-lines', { p0: n }) };
  const [showLaunch, setShowLaunch] = useState(false);
  const [localOpen, setOpen] = useState(false), open = disclosure?.open ?? localOpen;
  const toggle = () => { if (disclosure) { disclosure.toggle(); return; } if (!open) onExpand?.(); setOpen(value => !value); };
  const Icon = icons[tool.variant];
  const state = tool.state === 'failure' ? 'error' : tool.state === 'cancelled' || tool.state === 'uncertain' ? 'stopped' : tool.state === 'success' ? 'ok' : tool.state;
  const settledWithCue = state === 'error' || state === 'stopped';
  const expandable = tool.variant !== 'image' || !!(tool.imageResult || tool.output || body || inspect);
  const summary = open ? tool.details?.expandedSummary ?? tool.summary : tool.summary;
  const backgroundLabel = tool.launch?.promoted ? tx('common:activity.background-promoted') : tx(tool.jobId ? 'common:activity.background-started' : 'common:activity.background-starting');
  const exitLabel = tool.variant === 'bash' && tool.exitCode != null && tool.exitCode !== 0
    ? tx('tools:copy.exit-value', { p0: tool.exitCode }) : null;
  const diffStat = useMemo(
    () => (tool.variant === 'write' || tool.variant === 'edit') && tool.diffs?.length ? diffTotals(tool.diffs) : null,
    [tool.variant, tool.diffs],
  );
  const totals = settledWithCue ? null : diffStat;
  const linkHref = settledWithCue ? undefined : tool.href;
  const showPathLink = exitLabel === null && !!onOpenPath && !settledWithCue;

  return <div className="rounded-sm" data-tool-call-id={tool.identity !== 'job' ? tool.id : undefined} data-job-id={tool.identity === 'job' ? tool.id : undefined} data-tool-renderer={tool.variant} data-tool-name={tool.nativeName}>
    <div className={toolCss.root} data-state={state} data-variant={tool.variant}>
      <DisclosureRow
        running={tool.state === 'running'}
        icon={tool.icon ?? <Icon size={14}/>}
        title={tool.title} open={open && expandable} expandable={expandable} expandOnRowClick={tool.variant !== 'image' || !showPathLink} hasInteractiveSummary={!!summary && (showPathLink || !!linkHref)} keepContentWhenOpen onToggle={toggle}
        collapsedContent={<>{summary && <><span className={blockCss.separator} data-shimmer-decoration aria-hidden/>
          {showPathLink ? <button type="button" className={toolCss.fileLink} title={tool.path}
            onClick={event => { event.stopPropagation(); onOpenPath(); }} onKeyDown={summaryLinkKeyDown}><TextShimmer>{summary}</TextShimmer></button>
            : exitLabel === null && linkHref ? <a className={toolCss.fileLink} href={linkHref} target="_blank" rel="noopener noreferrer"
              onClick={event => event.stopPropagation()} onKeyDown={summaryLinkKeyDown}><TextShimmer>{summary}</TextShimmer></a>
              : <span className={toolCss.summary} data-error={exitLabel === null && state === 'error' || undefined} data-stopped={exitLabel === null && state === 'stopped' || undefined}><TextShimmer>{summary}</TextShimmer></span>}
        </>}{exitLabel !== null && <ExitCodeBadge label={exitLabel}/>}{!settledWithCue && tool.details?.summarySuffix && <TextShimmer className={toolCss.summarySuffix}>{tool.details.summarySuffix}</TextShimmer>}{totals !== null && <TextShimmer className={toolCss.diffStat}><span className={toolCss.diffAdded}>{`+${totals.added}`}</span>{' '}<span className={toolCss.diffRemoved}>{`-${totals.removed}`}</span></TextShimmer>}</>}>
        <div className={toolCss.bodyWrap}>
          {body ?? (tool.details ? <ToolDetails model={tool.details} onOpenAgent={onOpenAgent}/>
            : tool.variant === 'bash' ? <TerminalBlock command={tool.input ?? ''} output={tool.output} exitCode={tool.exitCode} background={tool.background}
              lifecycle={{ state: tool.state === 'success' ? 'done' : tool.state === 'failure' ? 'error' : tool.state === 'running' ? 'ongoing' : tool.state === 'assembled' ? 'idle' : 'warning', label: tx(`common:state.${tool.state}`) }}
              running={tool.state === 'running' || tool.state === 'assembled'} maxLines={Infinity} className={toolCss.terminalBody}
              labels={{ ...labels, signal: s => tx('tools:copy.signal-value', { p0: s }), exitCode: n => tx('tools:copy.exit-value', { p0: n }), noExitCode: tx('tools:tool-card.exit-status-unavailable'), running: tx('tools:tool-card.running'), failed: tx('tools:tool-card.failed'), done: tx('tools:tool-card.done'), noOutput: tx('tools:tool-card.no-output') }}/>
              : (tool.variant === 'write' || tool.variant === 'edit') && !['failure', 'cancelled', 'uncertain'].includes(tool.state) && tool.diffs?.length ? <><small className={toolCss.diffCaption}>{tx('tools:tool-card.requested-changes')}</small><DiffBlock className={toolCss.result} diffs={tool.diffs} maxLines={8} labels={{ ...labels, files: n => tx('tools:copy.value-file-s', { p0: n }) }}/>{tool.output && !tool.background && <pre className={toolCss.searchRecovery}>{tool.output}</pre>}</>
                : tool.variant === 'read' && tool.state === 'success' && !tool.background && tool.output !== undefined ? <ReadBlock className={toolCss.result} label={tool.path} lines={tool.output.split('\n').map(text => ({ text }))} maxLines={8} labels={{ ...labels, window: (n, total) => tx('tools:copy.value-of-value-lines', { p0: n, p1: total }) }}/>
                  : tool.variant === 'search' && tool.state === 'success' && !tool.background && tool.output !== undefined ? <SearchTextBlock className={toolCss.result} text={tool.output} label={tool.summary} truncated={!!tool.truncated}/>
                    : tool.variant === 'code' && tool.input ? <><div className={toolCss.bodyScroll}><CodeBlock code={tool.input} lang="typescript" copyLabel={labels.copy} copiedLabel={labels.copied}/></div>{tool.output && !tool.background && <div className={toolCss.ioCard}><div className={toolCss.ioSection}><span className={toolCss.ioLabel}>{tx('tools:tool-card.out')}</span><span className={toolCss.ioText} data-error={state === 'error' || undefined}>{tool.output}</span></div></div>}</>
                      : tool.imageResult ? <div className={blockCss.result}>{tool.artifacts}
                        {(tool.path || tool.output) && <div className={toolCss.imageMeta}>{tool.path && <div>{tool.path}</div>}{tool.output && <div>{tool.output}</div>}</div>}
                      </div>
                        : <div className={toolCss.ioCard}>
                          {tool.input && <div className={toolCss.ioSection} data-io-section=""><span className={toolCss.ioLabel}>{tx('tools:tool-card.in')}</span><span className={toolCss.ioText}>{tool.input}</span></div>}
                          {tool.input && tool.output && !tool.background && <span className={toolCss.ioDivider} aria-hidden data-io-divider/>}
                          {tool.output && !tool.background && <div className={toolCss.ioSection} data-io-section=""><span className={toolCss.ioLabel}>{tx('tools:tool-card.out')}</span><span className={toolCss.ioText} data-error={state === 'error' || undefined}>{tool.output}</span></div>}
                        </div>)}
          {!tool.imageResult && tool.artifacts}
          {(inspect || tool.launch) && <div className="flex items-center gap-1">
            {inspect && <ToolInspectionButton inspect={inspect}/>}
            {tool.launch && <Button variant="ghost" size="xs" className="text-muted-foreground" aria-expanded={showLaunch}
              aria-label={tx('common:activity.job-label', { name: tool.jobId ?? '' })} title={backgroundLabel}
              onClick={() => setShowLaunch(value => !value)}><IconInfoOutline14/></Button>}
          </div>}
          {tool.launch?.outputError && <span role="alert">{tool.launch.outputError}</span>}
          {tool.launch?.truncated && <span className={blockCss.caption}>{tx('common:activity.job-output-truncated')}</span>}
          {showLaunch && tool.launch && <div className={toolCss.handoff}>
            <span>{tx('common:activity.job-title', { id: tool.jobId ?? '' })} · {tool.jobStatus}</span>
            {tool.launch.outputPath && <code title={tool.launch.outputPath}>{tool.launch.outputPath}</code>}
            {tool.jobControls}
          </div>}
        </div></DisclosureRow>
      <span className="sr-only" aria-label={tx('tools:tool-card.tool-status')}>{tool.background ? backgroundLabel : tx(`common:state.${tool.state}`)}</span>
    </div>{children && <div className="flex flex-col gap-1 mt-1 mb-0.5 ml-(--message-inset) pl-2 border-l">{children}</div>}</div>;
}

/** Pure presentation: the Conversation owner supplies native location and fences. */
export function ToolInspectionButton({ inspect }: { inspect: () => Promise<void> }) {
  const tx = useTranslation(), [pending, setPending] = useState(false), [error, setError] = useState<string>();
  const run = async () => {
    if (pending) return;
    setPending(true); setError(undefined);
    try { await inspect(); } catch (cause) { setError(cause instanceof Error ? cause.message : String(cause)); }
    finally { setPending(false); }
  };
  return <><Button size="xs" variant="ghost" className={toolCss.inspectButton} disabled={pending} aria-busy={pending} onClick={() => void run()}><IconInspectOutline12/>{tx('tools:tool-card.inspect')}</Button>{error && <span role="alert">{error}</span>}</>;
}
