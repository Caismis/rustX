import { message } from '../../locale/translation';
import { useTranslation } from '../../locale/react';
import type { ReactNode } from 'react';
import { useSelector } from '@xstate/react';
import type { ExecutionPermissionMode as ApprovalMode, SessionModelConfig, SourceSettings } from '../../../../protocol/app-server/v106';
import type { AppServerClient } from '../../client/app-server';
import type { ProductHostWorkspaces } from '../../../shared/workspaces/host';
import { PermissionSelect } from '../../presentation/agent/PermissionSelect';
import { Button } from '@/components/ui/button';
import { SettingsActorContext, useSettingsActor, useSettingsTarget } from '../settings/machines/react';
import { SourceContext } from '../settings/source-context';
import { workspaceSettingsTarget, userSettingsTarget } from '../settings/projection';
import { useUnitEditing } from '../settings/forms/bridge';
import { catalogAdmits } from '../../bindings/model-catalog';
import { approvalMutation, workspaceApprovalBlock } from './approval';

/** Shared bounded configuration actor, independent of the Settings page tree. */
export function WorkspaceControls({ client, host, workspaceId, visible, presentationKey, children }: { visible: boolean; presentationKey: string; client: AppServerClient; host: ProductHostWorkspaces; workspaceId?: string; children: (source: SourceSettings | undefined, approval: WorkspaceApproval) => ReactNode }) {
  const tx = useTranslation();
  const { actor } = useSettingsTarget(client, workspaceId ? workspaceSettingsTarget(workspaceId) : userSettingsTarget, host, visible && !!workspaceId, presentationKey);
  const source = useSelector(actor, s => s.context.observation);
  const error = useSelector(actor, s => s.context.readError);
  const settled = useSelector(actor, s => s.matches({ authority: { attached: 'idle' } }));
  const diagnostic = settled && source?.target.kind === 'workspace' && !source.prospective_approval_mode
    ? source.prospective_diagnostic ?? tx('workspace:workspace-controls.permissions-unavailable') : undefined;
  const failure = error || diagnostic;
  const settling = failure?.includes('previous Session execution domain requires physical settlement')
    || failure?.includes('previous Workspace execution owner requires physical settlement')
    || failure?.includes('local execution Client has not reconnected or settled');
  return <SettingsActorContext value={actor}><SourceContext value={source}>
    <ApprovalScope source={source}>{children}</ApprovalScope>
    {failure && <span role="alert">{settling
      ? tx('workspace:workspace-controls.execution-settling')
      : <>{failure}<Button variant="ghost" size="sm" onClick={() => actor.send({ type: 'REFRESH' })}>{tx('workspace:workspace-controls.reread-workspace')}</Button></>}</span>}
  </SourceContext></SettingsActorContext>;
}
function useWorkspaceApproval(source?: SourceSettings) {
  const actor = useSettingsActor();
  const readError = useSelector(actor, s => s.context.readError);
  const reading = useSelector(actor, state => state.matches({ authority: { attached: 'reading' } }));
  const revision = source?.workspace?.revision ?? '';
  const unit = useUnitEditing<ApprovalMode>({ authored: source?.workspace?.authored?.approval_mode ?? undefined, blank: 'plan', revision, mutation: approvalMutation });
  return { actor, unit, reading, loading: !source && !readError, block: () => { const reason = workspaceApprovalBlock(actor); return reason && message(reason); } };
}
type WorkspaceApproval = ReturnType<typeof useWorkspaceApproval>;
function ApprovalScope({ source, children }: { source?: SourceSettings; children: (source: SourceSettings | undefined, approval: WorkspaceApproval) => ReactNode }) {
  const approval = useWorkspaceApproval(source);
  return children(source, approval);
}
export function WorkspacePermission({ source, approval, disabled = false }: { source?: SourceSettings; approval: WorkspaceApproval; disabled?: boolean }) {
  const tx = useTranslation();
  const { actor, unit } = approval;
  const blocked = disabled || !source?.prospective_approval_mode || !unit.admitted || unit.busy || unit.awaitingObservation || unit.reviewNeeded;
  const outcome = unit.outcome;
  const saving = unit.busy || outcome.kind === 'committed';
  // Reattaching a session revalidates the workspace. Keep its last label
  // for display only while the current read still gates edits and submission.
  const previous = useSelector(actor, state => state.context.staleObservation);
  const display = approval.loading ? previous : source;
  const value = saving && unit.draft ? unit.displayed : display?.prospective_approval_mode ?? undefined;
  const requested = display?.workspace?.authored?.approval_mode;
  return <div aria-busy={saving || approval.reading}><PermissionSelect value={value} disabled={blocked || unit.draft} choose={unit.apply}/>{!saving && <>
    {!unit.draft && requested && value && requested !== value && <small role="status" className="block text-xs text-muted-foreground">
      {tx('workspace:workspace-controls.limited')}
    </small>}
    {unit.draft && <small>{tx('workspace:workspace-controls.requested')}{' '}{unit.displayed === 'full_access' ? tx('workspace:workspace-controls.full-access') : unit.displayed === 'automatic' ? tx('workspace:workspace-controls.automatic') : tx('workspace:workspace-controls.plan')}</small>}
    {outcome.kind === 'conflict' && <small role="alert">{tx('workspace:workspace-controls.workspace-changed-your-selection-is-preserved')}</small>}
    {outcome.kind === 'rejected' && <small role="alert">{outcome.detail}</small>}
    {outcome.kind === 'uncertain' && <small role="alert">{tx('workspace:workspace-controls.outcome-uncertain-reread-before-another-change-no-replay')}</small>}
    {outcome.kind === 'saved' && !outcome.observed && <small role="status">{tx('workspace:workspace-controls.saved-awaiting-authoritative-observation')}</small>}
    {unit.intent && !unit.busy && <Button variant="ghost" size="sm" onClick={unit.discard}>{tx('workspace:workspace-controls.discard-requested-permission')}</Button>}
    {unit.reviewNeeded && <Button variant="ghost" size="sm" onClick={unit.review}>{tx('workspace:workspace-controls.review-current-revision')}</Button>}
    {unit.draft && !blocked && <Button variant="ghost" size="sm" onClick={() => unit.submit()}>{tx('workspace:workspace-controls.apply-requested-permission')}</Button>}
    {(unit.awaitingObservation || outcome.kind === 'uncertain' || outcome.kind === 'conflict') && <Button variant="ghost" size="sm" onClick={() => actor.send({ type: 'REFRESH' })}>{tx('workspace:workspace-controls.reread-permissions')}</Button>}
  </>}</div>;
}
/** The native catalog a Session created in this Workspace binds. Its choices
 * are draft Session intent, never Workspace configuration or Session state. */
export function sessionCatalog(source?: SourceSettings) {
  return source?.session_models?.kind === 'available' ? source.session_models.catalog : undefined;
}
/** Native says a Session cannot be created here, or no longer publishes the
 * draft model intent. Either way nothing is submitted. */
export function sessionModelBlock(source: SourceSettings | undefined, intent?: SessionModelConfig) {
  if (source?.session_models?.kind === 'unavailable') return message('workspace:copy.native-cannot-create-a-session-in-this-workspace-value', { p0: source.session_models.diagnostic });
  return intent && source && !catalogAdmits(sessionCatalog(source), intent.model, intent.profile ?? undefined)
    ? message('workspace:copy.the-selected-model-is-not-in-this-workspace-s-native-model-catalog-choose-a-model-again') : undefined;
}
