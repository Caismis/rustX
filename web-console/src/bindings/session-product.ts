import type { Translate } from '../locale/translation';
import type { ClientView, SessionView } from '../client/contracts';
import type { ThreadActiveFlag } from '../../../protocol/app-server/v91';

export type SessionRecovery = 'connect' | 'connection-settings' | 'open' | 'refresh';
/** `edit` is an edited-message send: a lineage handoff that must read as quiet
 * progress, never as a regeneration or a connection fault. */
export type SessionTransition = 'fork' | 'retry' | 'edit';
export interface SessionProductState {
  status: 'idle' | 'working' | 'queued' | 'stopping' | 'connecting' | 'reconnect' | 'unavailable' | 'uncertain' | 'failure' | 'waiting';
  label?: string;
  detail?: string;
  severity: 'quiet' | 'warning' | 'error';
  recovery?: { action: SessionRecovery; label: string };
}

/** Native active work as one fact for the header, navigation and transcript.
 * Waiting is never work. Stopping names this client's stop request for the
 * observed Attempt; only native settlement ends it. */
export type SessionActivity = { status: 'working' | 'stopping' | 'waiting'; labels: string[] };
export function deriveSessionActivity(tx: Translate, flags: readonly ThreadActiveFlag[], view?: Pick<SessionView, 'cancellation' | 'snapshot'>): SessionActivity {
  const cancellation = view?.cancellation;
  if (cancellation && cancellation.status !== 'uncertain' && cancellation.attemptId !== undefined && cancellation.attemptId === view?.snapshot?.attempt?.attempt_id) {
    return { status: 'stopping', labels: [tx('common:session-product.stopping')] };
  }
  if (flags.length) return { status: 'waiting', labels: flags.map(flag => tx(flag === 'waitingOnApproval' ? 'workspace:status.waitingApproval' : 'workspace:status.waitingAnswer')) };
  return { status: 'working', labels: [] };
}

/** Pure display projection. Stale snapshots never imply current execution or
 * settlement. Recovery only names an existing client operation; no replay. */
export function deriveSessionProductState(tx: Translate, state: Pick<ClientView, 'connection' | 'uncertain' | 'threadStatusSynchronized'>, view?: SessionView, sessionId = view?.id, transition?: SessionTransition): SessionProductState {
  if (view?.deleting) {
    if (view.error || state.uncertain.some(item => item.sessionId === sessionId)) return {
      status: 'uncertain', label: tx('common:session-product.deletion-needs-verification'), severity: 'warning',
      detail: view.error ?? tx('common:copy.the-delete-response-was-lost-reconnect-to-read-its-outcome-deletion-will-not-be-retried'),
      recovery: ['connecting', 'reconnecting', 'resynchronizing'].includes(state.connection) ? undefined : { action: 'connect', label: tx('common:session-product.reconnect-to-verify') },
    };
    return { status: 'stopping', label: tx('common:session-product.deleting-session'), severity: 'quiet' };
  }
  const connecting = ['connecting', 'reconnecting', 'resynchronizing'].includes(state.connection);
  const recovery: SessionProductState['recovery'] = connecting ? undefined
    : state.connection === 'incompatible' ? { action: 'connection-settings', label: tx('common:session-product.connection-settings') }
    : state.connection !== 'connected' ? { action: 'connect', label: tx('common:app.reconnect') }
    : !view || view.attachment === 'attaching' || view.attachment === 'resynchronizing' ? undefined
    : view.attachmentIntent !== 'wanted' || !view.target ? { action: 'open', label: tx('common:session-product.open-session') }
    : view.attachment !== 'attached' ? { action: 'refresh', label: tx('common:session-product.refresh-observation') } : undefined;
  const uncertain = state.uncertain.some(item => sessionId !== undefined && item.sessionId === sessionId)
    || view?.cancellation?.status === 'uncertain' || view?.modelMutation?.status === 'uncertain'
    || view?.snapshot?.jobs?.some(tool => tool.state === 'outcome_unknown')
    || view?.snapshot?.workflows?.runs.some(run => run.state.type === 'settled' && run.state.outcome === 'outcome_unknown');
  if (uncertain) return { status: 'uncertain', label: tx('common:session-product.needs-verification'), severity: 'warning', recovery,
    detail: tx('common:copy.an-operation-may-have-taken-effect-check-the-conversation-and-affected-work-before-trying-', { p0: view?.snapshot?.durability_failure ? tx('common:copy.storage-also-reported-a-failure-changes-may-not-be-saved') : '' }) };
  if (view?.snapshot?.durability_failure) return { status: 'failure', label: tx('common:session-product.changes-may-not-be-saved'), severity: 'error', recovery,
    detail: tx('common:copy.storage-reported-a-failure-resolve-the-storage-problem-before-continuing-inspect-the-recor') };
  if (view?.passiveHistory && !view.target && !view.error && state.connection === 'connected') {
    return { status: 'idle', severity: 'quiet', label: tx('common:session-product.history-only'),
      recovery: { action: 'open', label: tx('common:session-product.resume-chat') } };
  }
  if (state.connection === 'incompatible') return { status: 'failure', label: tx('common:session-product.connection-version-mismatch'), severity: 'error', recovery,
    detail: tx('common:copy.use-matching-web-and-server-versions-review-connection-settings-before-connecting-again') };
  if (recovery?.action === 'refresh') return { status: 'unavailable', label: tx('common:session-product.observation-unavailable'), severity: 'warning', recovery,
    detail: tx('common:session-product.observation-unavailable-detail') };
  // A deliberate lineage handoff can briefly release its attachment while the
  // physical connection stays healthy. This is progress, not recovery.
  if (transition && state.connection === 'connected' && !view?.error) return {
    status: 'connecting', severity: 'quiet',
    label: transition === 'fork' ? tx('common:session-product.forking')
      : transition === 'retry' ? tx('common:session-product.regenerating') : undefined,
  };
  if (state.connection === 'connected' && (view?.error || view?.attachment === 'error')) return {
    status: 'unavailable', severity: 'warning', label: tx('common:session-product.observation-unavailable'), recovery,
  };
  if (state.connection === 'connected' && view && view.attachmentIntent === 'wanted' && view.attachment === 'detached' && !view.target) {
    return { status: 'connecting', severity: 'quiet' };
  }
  if (recovery) return { status: 'reconnect', label: tx('common:session-product.connection-interrupted'), severity: 'warning', recovery,
    detail: recovery.action === 'open' ? tx('common:copy.open-this-session-to-continue-your-previous-requests-will-not-be-sent-again') : tx('common:copy.reconnect-to-see-current-work-your-previous-requests-will-not-be-sent-again') };
  if (connecting || view?.attachment === 'attaching' || view?.attachment === 'resynchronizing') return { status: 'connecting', severity: 'quiet' };
  const target=view?.target?.conversation_id??view?.nodeConversationId;
  const summaryStatus=view?.summary?.thread_status;
  const entry=(view?.threadStatus&&view.threadStatus.threadId===target?view.threadStatus:undefined)??(summaryStatus?.threadId===target?summaryStatus:undefined);
  if(entry&&state.connection==='connected'&&state.threadStatusSynchronized!==false) {
    switch(entry.status.type) {
      case 'notLoaded':return {status:'idle',severity:'quiet'};
      case 'idle':return {status:'idle',severity:'quiet'};
      case 'systemError':return {status:'failure',severity:'error',label:tx('workspace:status.systemError')};
      case 'active': {
        const activity = deriveSessionActivity(tx, entry.status.activeFlags, view);
        return { status: activity.status, severity: 'quiet', label: activity.labels.join(' · ') || undefined };
      }
    }
  }
  if (view && !view.error && (view.observationState === 'attached' || view.observationState === 'checkpointLoading' || view.observationState === 'subscribePending')) return { status: 'connecting', severity: 'quiet' };
  if (view?.error || view?.observationState === 'unavailable' || view?.observationState === 'resyncRequired') return { status: 'unavailable', severity: 'warning', label: tx('common:session-product.observation-unavailable') };
  return { status: 'unavailable', severity: 'quiet' };

}
