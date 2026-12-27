import { useState } from 'react';
import type { SkillDescriptor, SourceScope, SourceSettings } from '../../../../../protocol/app-server/v105';
import { RpcFailure } from '../../../client/errors';
import { WorkspaceHostError } from '../../../../shared/workspaces/host';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Switch } from '@/components/ui/switch';
import { UnitOutcomeNotice, useUnitEditing, type UnitEditing } from '../../settings/forms/bridge';
import { resourceCatalogCss } from './resourceCatalogCss';

export function SkillAvailability({ skill, pending, onPause, onRefresh }: {
  onRefresh: () => void;
  skill: SkillDescriptor; pending: boolean; onPause: (skill: SkillDescriptor, paused: boolean) => Promise<void>;
}) {
  const tx = useTranslation();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string>();
  return <div className={resourceCatalogCss.availability} aria-busy={saving || pending}>
    <Switch aria-label={tx('settings:catalog.enable', { name: skill.catalog.name })} checked={!skill.paused}
      disabled={pending || saving || !skill.pause_revision || !!error}
      onCheckedChange={enabled => {
        setSaving(true);
        void onPause(skill, !enabled).catch(reason => {
          const conflict = (reason instanceof RpcFailure && reason.error.data?.kind === 'source_conflict')
            || (reason instanceof WorkspaceHostError && reason.kind === 'source_conflict');
          setError(conflict ? tx('resources:skills.changed') : String(reason));
        }).finally(() => setSaving(false));
      }} />
    {error && <>
      <span role="alert" className="text-sm wrap-anywhere">{error}</span>
      <Button variant="outline" size="sm" disabled={pending} onClick={onRefresh}>{tx('resources:refresh')}</Button>
    </>}
  </div>;
}

/** A refused quick gesture keeps its draft intent — the control it disabled
 * must offer the recovery itself: rebase on the reviewed revision and retry,
 * or abandon the intent and show the committed fact again. */
export function FailedIntentRecovery<T>({ unit }: { unit: UnitEditing<T> }) {
  const tx = useTranslation();
  const failed = unit.outcome.kind === 'rejected' || unit.outcome.kind === 'uncertain' || unit.outcome.kind === 'conflict';
  if (!unit.intent || !(unit.reviewNeeded || failed)) return null;
  return <div className={resourceCatalogCss.availability}>
    <Button size="sm" variant="outline" onClick={() => { unit.review(); unit.submit(!unit.draft); }}>{tx('settings:aria.retry')}</Button>
    <Button size="sm" variant="ghost" onClick={unit.discard}>{tx('settings:bridge.discard-draft')}</Button>
  </div>;
}

/** Quick selection edits the same semantic unit as the full permission editor. */
export function ResourceAvailability({ name, valid, source, scope, revision }: {
  family: 'agent'; name: string; valid: boolean | undefined;
  source: SourceSettings; scope: SourceScope; revision: string;
}) {
  const tx = useTranslation();
  const authored = (scope === 'user' ? source.user : source.workspace)?.authored?.agent?.agents;
  const unit = useUnitEditing<string[]>({ authored: authored ?? undefined, blank: [], revision,
    mutation: value => ({ kind: 'config', mutation: { unit: 'agents', authored: value } }) });
  const names = unit.draft ? unit.displayed : authored ?? source.resolved?.agent?.agents ?? source.prospective_resources?.main?.agents ?? [];
  const selected = names.includes(name);
  const review = !!unit.draft || unit.reviewNeeded;
  return <div className={resourceCatalogCss.availability} aria-busy={unit.busy || unit.awaitingObservation}>
    <Switch aria-label={tx('settings:catalog.enable', { name })} checked={selected}
      disabled={review || !unit.writable || !unit.admitted || unit.busy || valid === false && !selected}
      onCheckedChange={enabled => unit.apply(enabled ? [...new Set([...names, name])] : names.filter(item => item !== name))}/>
    <FailedIntentRecovery unit={unit} />
    <UnitOutcomeNotice title={name} outcome={unit.outcome}/>
  </div>;
}
