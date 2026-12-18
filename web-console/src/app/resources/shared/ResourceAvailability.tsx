import { createPortal } from 'react-dom';
import type { SourceMutation, SourceScope, SourceSettings } from '../../../../../protocol/app-server/v101';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Switch } from '@/components/ui/switch';
import { UnitOutcomeNotice, useUnitEditing, type UnitEditing } from '../../settings/forms/bridge';
import { Select, SelectItem, SelectPopup, SelectTrigger, SelectValue } from '@/components/ui/select';
import { SlidersHorizontalIcon } from 'lucide-react';
import { SettingsNotice } from '../../settings/SettingsFeedback';
import { resourceCatalogCss } from './resourceCatalogCss';

type Selection = 'all' | string[];

/** Root-agent policy is independent of which skills happen to be discovered
 * today. Per-card toggles author exact lists; this control also exposes the
 * dynamic all policy and removal of a Workspace override. */
export function SkillSelectionPolicy({ slot, disabled, source, scope, revision, skillNames }: {
  slot?: HTMLElement | null; disabled?: boolean; source: SourceSettings; scope: SourceScope; revision: string; skillNames?: string[];
}) {
  const tx = useTranslation();
  const authored = (scope === 'user' ? source.user : source.workspace)?.authored?.agent?.skills ?? undefined;
  const unit = useUnitEditing<Selection>({ authored, blank: [], revision,
    mutation: value => ({ kind: 'config', mutation: { unit: 'skills', authored: value } }) });
  const selection = unit.draft ? unit.displayed : authored ?? source.resolved?.agent?.skills ?? 'all';
  const mode = scope === 'workspace' && !unit.authoredPresent && !unit.draft ? 'inherit'
    : selection === 'all' ? 'all' : selection.length ? 'selected' : 'none';
  const blocked = unit.draft || unit.reviewNeeded || !unit.writable || !unit.admitted || unit.busy;
  const canFreeze = selection !== 'all' || skillNames !== undefined;
  const catalogIncomplete = selection === 'all' && skillNames === undefined;
  const options = [
    ...(scope === 'workspace' ? [{ value: 'inherit', label: tx('resources:skills.inherit') }] : []),
    { value: 'all', label: tx('resources:skills.all') },
    { value: 'selected', label: tx('resources:skills.selected') },
    { value: 'none', label: tx('resources:skills.none') },
  ];
  const picker = <section aria-label={tx('resources:skills.selection')} aria-busy={unit.busy || unit.awaitingObservation || catalogIncomplete}>
    <Select items={options} value={mode} disabled={disabled || blocked} onValueChange={next => {
      if (!next || blocked || next === 'selected' && !canFreeze) return;
      if (next === 'inherit') { if (unit.authoredPresent) unit.submit(true); }
      else unit.apply(next === 'all' ? 'all' : next === 'none' ? [] : selection === 'all' ? skillNames! : selection);
    }}>
      <SelectTrigger aria-label={tx('resources:skills.selection')} size="sm" className="min-w-0 text-[13px] sm:text-[13px]">
        <SlidersHorizontalIcon aria-hidden="true" className="size-3.5" />
        <SelectValue>{mode === 'all' ? tx('resources:skills.all-short') : undefined}</SelectValue>
      </SelectTrigger>
      <SelectPopup>
        {options.map(({ value, label }) => <SelectItem key={value} value={value} disabled={value === 'selected' && !canFreeze}>{label}</SelectItem>)}
      </SelectPopup>
    </Select>
  </section>;
  return <>
    {slot ? createPortal(picker, slot) : picker}
    <FailedIntentRecovery unit={unit} />
    <SettingsNotice text={unit.reviewNeeded && unit.outcome.kind !== 'conflict' ? tx(unit.committed && !unit.draft ? 'settings:forms.committed-changed-elsewhere' : 'settings:forms.changed-elsewhere') : undefined} />
    <UnitOutcomeNotice title={tx('resources:skills.title')} outcome={unit.outcome}/>
  </>;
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
export function ResourceAvailability({ family, name, valid, source, scope, revision, skillNames, skillEnabledByDefault }: {
  family: 'skill' | 'agent'; name: string; valid: boolean | undefined;
  source: SourceSettings; scope: SourceScope; revision: string; skillNames?: string[];
  skillEnabledByDefault?: boolean;
}) {
  const tx = useTranslation();
  const agent = (scope === 'user' ? source.user : source.workspace)?.authored?.agent;
  const authored = family === 'skill' ? agent?.skills : agent?.agents;
  const mutation = (value: Selection | null): SourceMutation => family === 'skill'
    ? { kind: 'config', mutation: { unit: 'skills', authored: value } }
    : { kind: 'config', mutation: { unit: 'agents', authored: value === 'all' ? null : value } };
  const unit = useUnitEditing<Selection>({ authored: authored ?? undefined, blank: [], revision, mutation });
  const main = source.prospective_resources?.main;
  const effective = family === 'skill' ? source.resolved?.agent?.skills ?? 'all' : source.resolved?.agent?.agents ?? main?.agents;
  const selection = unit.draft ? unit.displayed : authored ?? effective ?? [];
  const names = Array.isArray(selection) ? selection : skillNames ?? (source.prospective_resources?.definitions ?? []).filter(row => row.family === family && row.valid).map(row => row.name);
  const selected = selection === 'all' ? skillEnabledByDefault ?? true : names.includes(name);
  const review = !!unit.draft || unit.reviewNeeded;
  const catalogIncomplete = family === 'skill' && selection === 'all' && skillNames === undefined;
  return <div className={resourceCatalogCss.availability} aria-busy={unit.busy || unit.awaitingObservation || catalogIncomplete}>
    <Switch aria-label={tx('settings:catalog.enable', { name })} checked={selected}
      disabled={review || !unit.writable || !unit.admitted || unit.busy || valid === false && !selected
        || family === 'skill' && selection === 'all' && skillNames === undefined}
      onCheckedChange={enabled => unit.apply(enabled ? [...new Set([...names, name])] : names.filter(item => item !== name))}/>
    <FailedIntentRecovery unit={unit} />
    <UnitOutcomeNotice title={name} outcome={unit.outcome}/>
  </div>;
}
