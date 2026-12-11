import type { RuntimeClientContextView, RuntimeClientCompactionOperation, CompactionMode } from '../../../../protocol/app-server/v88';
import type { AppServerClient } from '../../client/app-server';
import { compactionNoticeKey } from '../../client/compaction-notices';
import type { CompactionRequestEvidence } from '../../client/contracts';
import { useClientSelector, sameValue } from '../../client/selectors';
import { useTranslation } from '../../locale/react';
import { CompactionMessage } from '../../presentation/agent/Message';
import { TextShimmer } from '../../presentation/primitives/TextShimmer';

/** Request evidence never substitutes for an authoritative native lifecycle. */
export function compactionPresentation(context?: RuntimeClientContextView, request?: CompactionRequestEvidence) {
  if (context?.compaction_in_progress) return { state: 'running' as const };
  if (request?.status === 'submitting') return { state: 'submitting' as const };
  if (request?.status === 'uncertain') return { state: 'uncertain' as const };
  const newerCommit = !!request && (context?.compaction_count ?? 0) > request.baselineCount;
  if (request?.status === 'skipped' && !newerCommit) return { state: 'skipped' as const };
  if (request?.status === 'cancelled' && !newerCommit) return { state: 'cancelled' as const };
  if (request?.status === 'succeeded' && !newerCommit) return { state: 'succeeded' as const };
  if (request?.status === 'failed' && !newerCommit) return { state: 'failed' as const, diagnostic: request.diagnostic };
  if (context?.compaction_error) return { state: 'failed' as const, diagnostic: context.compaction_error };
  if (request?.status === 'succeeded' || context?.latest_compaction) return { state: 'succeeded' as const };
  return undefined;
}

type RunningCopy = 'agent:context.running' | 'agent:context.blocking' | 'agent:context.overflow'
  | 'agent:context.generating' | 'agent:context.waiting';

/** What one compaction fact contributes to the Chat reading flow.
 *
 * `center` sits in the main reading flow and needs the reader's attention;
 * `periphery` is a quiet, non-card indicator at the edge of the frontier. A
 * committed checkpoint is not a seat at all: CompactionCheckpoint renders it in
 * the transcript at its native anchor. */
export type CompactionSeatNode =
  | { placement: 'center'; kind: 'running'; title: 'agent:context.command-title' | 'agent:context.summary-title';
      copy: RunningCopy; operationId?: string; uncertain: boolean }
  | { placement: 'center'; kind: 'failed'; operation: RuntimeClientCompactionOperation }
  | { placement: 'center'; kind: 'command'; state: 'running' | 'submitting' | 'uncertain' | 'failed' | 'skipped' | 'cancelled' | 'succeeded'; diagnostic?: string }
  | { placement: 'periphery'; kind: 'background'; operation: RuntimeClientCompactionOperation };

const runningCopy = (mode: CompactionMode | undefined): RunningCopy => mode === 'blocking' ? 'agent:context.blocking'
  : mode === 'overflow' ? 'agent:context.overflow'
    : mode === 'proactive' ? 'agent:context.generating'
      : 'agent:context.running';

/** Map native compaction facts to the closed set of seats the Chat view renders. */
export function projectCompactionSeat(context: RuntimeClientContextView | undefined,
  request: CompactionRequestEvidence | undefined,
  dismissed: ReadonlySet<string> | undefined): readonly CompactionSeatNode[] {
  const operations = context?.compaction_operations ?? [];
  const progress = context?.compaction_progress;
  const nodes: CompactionSeatNode[] = [];
  for (const operation of operations) {
    const phase = operation.status.phase;
    if (phase === 'committed' || dismissed?.has(compactionNoticeKey(operation))) continue;
    const mode = progress?.operation_id === operation.status.operation_id ? progress.mode : undefined;
    if (phase === 'failed') {
      const background = mode === 'proactive' || mode == null && operation.status.triggering_attempt_id != null;
      if (!background || operation.status.waiting_attempt_id != null) nodes.push({ placement: 'center', kind: 'failed', operation });
      continue;
    }
    // foreground_waiting holds the main request regardless of the operation's
    // own mode. Everything else is foreground only for a blocking mode.
    const foreground = phase === 'foreground_waiting'
      || mode === 'blocking' || mode === 'overflow' || mode === 'manual';
    if (foreground) {
      nodes.push({ placement: 'center', kind: 'running', title: 'agent:context.summary-title',
        copy: phase === 'foreground_waiting' && (mode === undefined || mode === 'proactive')
          ? 'agent:context.waiting' : runningCopy(mode), operationId: operation.status.operation_id, uncertain: false });
    } else if ((phase === 'generating' || phase === 'retrying') && operation.live) {
      nodes.push({ placement: 'periphery', kind: 'background', operation });
    }
    // ready / cancelled / superseded / no_effect are scheduler bookkeeping, not
    // Chat facts: they never surface here.
  }
  const synthetic = !!context?.compaction_in_progress
    && !operations.some(operation => operation.status.operation_id === progress?.operation_id);
  const joinedRequest = synthetic && !!request && (request.status === 'submitting' || request.status === 'uncertain')
    && context?.manual_compaction?.request_id === request.requestId && !context.manual_compaction.released;
  if (synthetic) {
    nodes.push({ placement: 'center', kind: 'running', title: 'agent:context.command-title',
      copy: runningCopy(progress?.mode), operationId: progress?.operation_id,
      uncertain: joinedRequest && request?.status === 'uncertain' });
  }
  // Compaction in the journal can start before the command's own receipt.
  const pendingRequest = request?.status === 'submitting' || request?.status === 'uncertain';
  const manualStarting = progress?.mode === 'manual' && request?.status === 'submitting';
  const presentation = synthetic && (joinedRequest || manualStarting || !pendingRequest)
    ? undefined : compactionPresentation(context && { ...context, compaction_in_progress: false }, request);
  // A committed checkpoint owns its own history; a success card beside it would
  // be a second seat for the same fact.
  const manual = presentation?.state === 'succeeded' && context?.projection_head ? undefined : presentation;
  if (manual) {
    nodes.push({ placement: 'center', kind: 'command', state: manual.state, diagnostic: 'diagnostic' in manual ? manual.diagnostic : undefined });
  }
  return nodes;
}

/** Compaction lives in the Chat reading flow, alongside the messages it follows. */
export function ContextSeat({ client, sessionId }: { client: AppServerClient; sessionId: string }) {
  const tx = useTranslation();
  const facts = useClientSelector(client, state => {
    const view = state.views[sessionId];
    return { context: view?.snapshot?.context, request: view?.compactionRequest,
      dismissed: view?.snapshot && view.compactionNotices?.get(view.snapshot.conversation_id)?.dismissed,
      current: state.connection === 'connected' && view?.attachment === 'attached' };
  }, sameValue);
  const context = facts.current ? facts.context : undefined;
  const nodes = projectCompactionSeat(context, facts.request, facts.dismissed);
  if (!nodes.length) return null;
  const periphery = nodes.filter(node => node.placement === 'periphery');
  return <div data-context-seat="" role="status" aria-live="polite">
    {nodes.map(node => node.placement === 'center'
      ? <CenterSeat key={node.kind === 'command' ? 'command' : node.kind === 'failed' ? `failed:${compactionNoticeKey(node.operation)}` : `running:${node.operationId ?? 'current'}`}
          node={node} client={client} sessionId={sessionId} current={facts.current}/>
      : null)}
    {periphery.length > 0 && <div data-compaction-periphery="" className="flex items-center gap-2 text-xs opacity-60">
      {periphery.map(node => <span key={compactionNoticeKey(node.operation)} data-compaction-operation={node.operation.status.operation_id}
        data-compaction-phase={node.operation.status.phase} data-compaction-live={node.operation.live}>
        <TextShimmer active>{tx(node.operation.status.phase === 'retrying' ? 'agent:context.retrying' : 'agent:context.generating')}</TextShimmer>
      </span>)}
    </div>}
  </div>;
}

function CenterSeat({ node, client, sessionId, current }: {
  node: Extract<CompactionSeatNode, { placement: 'center' }>; client: AppServerClient; sessionId: string; current: boolean;
}) {
  const tx = useTranslation();
  if (node.kind === 'running') return <div data-compaction-foreground="" data-compaction-operation={node.operationId}>
    <CompactionMessage title={tx(node.title)} summary={tx(node.copy)} running>
      {node.uncertain && <p>{tx('agent:context.uncertain')}</p>}
    </CompactionMessage>
  </div>;
  if (node.kind === 'failed') {
    const { status, live } = node.operation;
    return <div data-compaction-operation={status.operation_id} data-compaction-phase={status.phase} data-compaction-live={live}>
      <CompactionMessage title={tx('agent:context.summary-title')} summary={tx('agent:context.summary-failed')} error>
        {status.diagnostic && <p>{status.diagnostic}</p>}
      </CompactionMessage>
    </div>;
  }
  if (node.state === 'succeeded') return <CompactionMessage title={tx('agent:context.command-title')} summary={tx('agent:context.succeeded')}/>;
  if (node.state === 'skipped') return <div>{tx('agent:context.skipped')}</div>;
  if (node.state === 'cancelled') return <div>{tx('agent:context.cancelled')}</div>;
  const running = node.state === 'running' || node.state === 'submitting';
  const uncertain = node.state === 'uncertain';
  const diagnostic = node.diagnostic;
  return <div data-compaction-command="">
    <CompactionMessage title={tx('agent:context.command-title')} summary={[tx(running ? 'agent:context.running' : node.state === 'failed' ? 'agent:context.failed' : 'agent:context.uncertain'), running && uncertain ? tx('agent:context.uncertain') : undefined].filter(Boolean).join(' · ')} running={running} error={node.state === 'failed'}>
      {(diagnostic || uncertain) && <>
        {diagnostic && <p>{diagnostic}</p>}
        {uncertain && <p>{tx('agent:context.uncertain')} · {tx('agent:context.repair')}</p>}
        {current && <button className="my-1 px-2 py-1 border border-current rounded-[var(--dsw-radius-sm)] bg-transparent text-inherit cursor-pointer focus-visible:outline-2" type="button" onClick={() => { void client.refresh(sessionId).catch(() => {}); }}>{tx('agent:context.refresh')}</button>}
      </>}
    </CompactionMessage>
  </div>;
}
