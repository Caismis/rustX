import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Source-derived; see PROVENANCE.md. */
// Adapted from DeepSeek Harness ui-goal GoalBar: the strip, phase labels, icon
// actions, single-flight controls and inline edit form. rustX GoalDomain owns
// phase, revision, budget, CAS and every value/transition limit; this card owns
// only its draft, action feedback and a lock pending authority.
import { MoreHorizontalIcon } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Textarea } from '@/components/ui/textarea';
import { Menu } from '../../presentation/primitives/Menu';
import { Modal } from '../../presentation/primitives/Modal';
import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import type { GoalMutation, GoalRef, RuntimeClientGoalSnapshot } from '../../../../protocol/app-server/v91';
import type { GoalDockState } from '../../bindings/composer-context';
import type { GoalControlOutcome } from '../../client/contracts';
import {
  IconCheckOutline14, IconCloseOutline16, IconEditOutline16, IconGoalOutline16, IconPauseOutline16, IconPlayOutline16,
} from '../../presentation/primitives/icons';
import { Input as TextInput } from '@/presentation/primitives/Input';

type Field = 'objective' | 'budget';
/** A control outcome not yet followed by a successful authoritative snapshot read. */
type Awaiting = { at: object | undefined; kind: 'applied' | 'rejected' | 'uncertain' };

const BudgetGlyph = () => <svg width={14} height={14} viewBox="0 0 14 14" fill="none" aria-hidden>
  <path d="M2.5 4h9M2.5 7h6M2.5 10h3.5" stroke="currentColor" strokeWidth="1.2" />
</svg>;

/** `GoalMutation::Budget.rounds` is a wire `u32`. The draft is parsed exactly,
 * through `BigInt`, so a decimal the protocol integer cannot represent is refused
 * here rather than after a lossy conversion: `Number` would silently round a large
 * value, reach `Infinity`, and serialize as JSON `null`. This is representability
 * only — GoalDomain still owns the range, the consumption floor and legality. */
const U32_MAX = 0xffff_ffffn;
function parseBudget(draft: string): number | undefined {
  if (!/^[1-9]\d*$/.test(draft)) return undefined;
  const parsed = BigInt(draft);
  return parsed > U32_MAX ? undefined : Number(parsed);
}

/** The user-facing status word for each durable phase. `complete` never
 * reaches this card — the dock is hidden for a finished Goal — but the map is
 * total so a phase can never render as a blank label. */



export function GoalDock({ state, observation, disabled, mutate, loadObjective }: {
  state: GoalDockState | undefined;
  /** Identity of the rendered authoritative snapshot. The client replaces it only after a successful read. */
  observation: object | undefined;
  disabled: boolean;
  mutate: (expected: GoalRef, mutation: GoalMutation) => Promise<GoalControlOutcome>;
  loadObjective?: (expected: GoalRef) => Promise<string>;
}) {
  const tx = useTranslation();
  const STATUS: Record<RuntimeClientGoalSnapshot['phase'], string> = {
  active: tx('agent:copy.active'), paused: tx('agent:copy.paused'), blocked: tx('agent:copy.blocked'), complete: tx('agent:copy.complete'),
};
  const AWAITING: Record<Awaiting['kind'], string> = {
  applied: tx('agent:copy.goal-control-applied-controls-stay-locked-until-the-authoritative-goal-state-is-reread'),
  rejected: tx('agent:copy.controls-stay-locked-until-the-authoritative-goal-state-is-reread'),
  uncertain: tx('agent:copy.goal-control-outcome-uncertain-it-was-not-replayed-waiting-for-an-authoritative-reread'),
};
  const goal = state?.goal;
  const [editing, setEditing] = useState<{ field: Field; draft: string }>();
  const [menu, setMenu] = useState(false);
  const [confirmation, setConfirmation] = useState<{ action: 'block' | 'complete'; expected: GoalRef; reason: string }>();
  const [pending, setPending] = useState(false);
  const [reading, setReading] = useState(false);
  const readingObjective = useRef(false), readGeneration = useRef(0);
  const currentGoal = useRef(goal); currentGoal.current = goal;
  useEffect(() => () => { readGeneration.current++; }, []);
  const [error, setError] = useState<string>();
  const [awaiting, setAwaiting] = useState<Awaiting>();
  const inFlight = useRef(false);
  const latestObservation = useRef(observation);
  const returnFocus = useRef<Field>(undefined);
  const objectiveButton = useRef<HTMLButtonElement>(null);
  const budgetButton = useRef<HTMLButtonElement>(null);
  useEffect(() => { latestObservation.current = observation; }, [observation]);
  // A new identity invalidates the local form: a surviving draft must not
  // write over a different Goal.
  const id = goal?.reference.id;
  const [formId, setFormId] = useState(id);
  if (formId !== id) {
    setFormId(id);
    setEditing(undefined); setError(undefined); setConfirmation(undefined); setMenu(false);
  }
  // A draft is never saved over an authoritative value its author did not see.
  // Revision-only changes (an admitted autonomous round) keep the draft.
  const objective = goal?.objective, budget = goal?.autonomous_round_budget;
  useEffect(() => { setEditing(current => current?.field === 'objective' ? undefined : current); }, [objective]);
  useEffect(() => { setEditing(current => current?.field === 'budget' ? undefined : current); }, [budget]);
  useEffect(() => { if (goal?.objective_deferred) setEditing(current => current?.field === 'objective' ? undefined : current); }, [goal?.reference.revision, goal?.objective_deferred]);
  useEffect(() => {
    if (editing || !returnFocus.current) return;
    (returnFocus.current === 'objective' ? objectiveButton : budgetButton).current?.focus();
    returnFocus.current = undefined;
  });

  if (!state || !goal) return null;
  // Only a newer authoritative observation releases the lock: never request
  // completion, acknowledgement alone, a rerender or a timer.
  const locking = awaiting !== undefined && awaiting.at === observation ? awaiting : undefined;
  const locked = disabled || pending || !!locking;
  const run = async (mutation: GoalMutation, field?: Field) => {
    if (inFlight.current) return;
    inFlight.current = true; setPending(true); setError(undefined);
    // The rendered authoritative GoalRef is the CAS token. Nothing is retried.
    const outcome = await mutate(goal.reference, mutation);
    inFlight.current = false; setPending(false);
    if (outcome.status === 'obsolete') return;
    if (outcome.status === 'rejected') setError(outcome.reason);
    if (outcome.status === 'applied' && field) { returnFocus.current = field; setEditing(undefined); }
    if (outcome.status === 'uncertain' || !outcome.observed) setAwaiting({ at: latestObservation.current, kind: outcome.status });
  };
  // Input grammar and wire representability only. GoalDomain owns the budget
  // range, the consumption floor and transition legality.
  const budgetRounds = editing?.field === 'budget' ? parseBudget(editing.draft) : undefined;
  const draftValid = !!editing && (editing.field === 'objective' ? editing.draft.trim() !== '' : budgetRounds !== undefined);
  const save = () => {
    if (!editing || locked) return;
    if (editing.field === 'objective') {
      const objective = editing.draft.trim();
      if (objective) void run({ action: 'edit', objective }, 'objective');
      return;
    }
    // A Budget mutation is constructed only from a losslessly representable value.
    if (budgetRounds !== undefined) void run({ action: 'budget', rounds: budgetRounds }, 'budget');
  };
  const cancel = () => { if (!editing || pending) return; returnFocus.current = editing.field; setEditing(undefined); };
  const open = async (field: Field) => {
    setError(undefined);
    if (field !== 'objective' || !goal.objective_deferred) { setEditing({ field, draft: field === 'objective' ? goal.objective : String(goal.autonomous_round_budget) }); return; }
    if (!loadObjective || readingObjective.current) return;
    readingObjective.current = true; setReading(true);
    const token = ++readGeneration.current, expected = goal.reference;
    const current = () => token === readGeneration.current && currentGoal.current?.reference.id === expected.id && currentGoal.current.reference.revision === expected.revision;
    try { const original = await loadObjective(expected); if (current()) setEditing({ field, draft: original }); }
    catch (error) { if (current()) setError(String(error).slice(0, 512)); }
    finally { readingObjective.current = false; if (token === readGeneration.current) setReading(false); }
  };
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Escape') { event.preventDefault(); cancel(); }
    else if (event.key === 'Enter' && !event.nativeEvent.isComposing) { event.preventDefault(); save(); }
  };
  const disarmed = goal.phase === 'active' && goal.activation === 'disarmed';
  const label = disarmed ? tx('agent:goal-dock.disarmed') : tx('agent:copy.value-goal', { p0: STATUS[goal.phase] });
  const stale = confirmation && (confirmation.expected.id !== id || confirmation.expected.revision !== goal.reference.revision);
  const confirm = () => {
    if (!confirmation || stale || locked || confirmation.action === 'block' && !confirmation.reason.trim()) return;
    setConfirmation(undefined);
    void run(confirmation.action === 'complete' ? { action: 'complete' } : { action: 'block', reason: confirmation.reason.trim() });
  };

  return <section data-goal-dock="" className="box-border flex-none my-0 mx-auto w-[calc(100%-2*var(--dsh-composer-side-clearance)-4*var(--dsh-composer-dock-inset))] max-w-[calc(var(--dsh-composer-card-max-width)-4*var(--dsh-composer-dock-inset))] [border:0.5px_solid_var(--dsw-alias-border-l1)] rounded-[var(--dsw-radius-md)] bg-[var(--dsw-specific-tip)]" aria-label={tx('agent:goal-dock.goal')} data-goal-phase={goal.phase}>
    <div className="box-border flex items-center gap-[10px] w-full min-h-[36px] pt-[4px] pr-[5px] pb-[4px] pl-[12px] max-[520px]:flex-wrap" title={goal.phase === 'blocked' ? goal.blocked_reason ?? undefined : undefined}>
      <span className="inline-flex flex-none [color:var(--dsw-alias-label-tertiary)]" aria-hidden><IconGoalOutline16 size={14} /></span>
      {editing
        ? <TextInput unstyled className="flex-1 min-w-0 h-[26px] px-[8px] py-0 [border:0.5px_solid_var(--dsw-alias-border-l4)] rounded-[var(--dsw-radius-sm)] bg-[var(--dsw-alias-bg-base)] text-[13px] leading-[20px] [color:var(--dsw-alias-label-primary)] outline-none focus:[border-color:var(--dsw-alias-state-business-primary)]" autoFocus aria-label={editing.field === 'objective' ? tx('agent:goal-dock.goal-objective') : tx('agent:goal-dock.autonomous-round-budget')}
          {...editing.field === 'budget' ? { type: 'number', min: 1, step: 1, inputMode: 'numeric' as const } : { type: 'text' }}
          value={editing.draft} disabled={pending} onChange={event => setEditing({ field: editing.field, draft: event.target.value })} onKeyDown={onKeyDown} />
        : <><span className="flex-none text-[13px] leading-[24px] font-medium [color:var(--dsw-alias-label-primary)]">{label}</span><span className="flex-1 min-w-0 overflow-hidden text-[13px] leading-[20px] [color:var(--dsw-alias-label-primary-dimmed)] text-ellipsis whitespace-nowrap max-[520px]:basis-full max-[520px]:order-3 max-[520px]:whitespace-normal" title={goal.objective}>{goal.objective}</span></>}
      <span className="flex-none text-[12px] leading-[20px] [color:var(--dsw-alias-label-tertiary)] whitespace-nowrap">{goal.autonomous_rounds_consumed}/{goal.autonomous_round_budget} {tx('agent:goal-dock.rounds')}</span>
      <div className="flex flex-none items-center gap-[6px] max-[520px]:ml-auto">{editing ? <>
        <button type="button" className="inline-flex items-center justify-center w-[28px] h-[28px] p-0 border-none rounded-full [corner-shape:round]! bg-transparent [color:var(--dsw-alias-label-tertiary)] cursor-pointer hover:not-disabled:bg-[var(--dsw-alias-interactive-bg-hover)] hover:not-disabled:[color:var(--dsw-alias-label-secondary)] focus-visible:[outline:2px_solid_var(--dsw-alias-label-tertiary)] focus-visible:-outline-offset-2 disabled:opacity-40 disabled:cursor-default" aria-label={editing.field === 'objective' ? tx('agent:goal-dock.save-goal-objective') : tx('agent:goal-dock.save-round-budget')} disabled={locked || !draftValid} onClick={save}><IconCheckOutline14 /></button>
        <button type="button" className="inline-flex items-center justify-center w-[28px] h-[28px] p-0 border-none rounded-full [corner-shape:round]! bg-transparent [color:var(--dsw-alias-label-tertiary)] cursor-pointer hover:not-disabled:bg-[var(--dsw-alias-interactive-bg-hover)] hover:not-disabled:[color:var(--dsw-alias-label-secondary)] focus-visible:[outline:2px_solid_var(--dsw-alias-label-tertiary)] focus-visible:-outline-offset-2 disabled:opacity-40 disabled:cursor-default" aria-label={tx('agent:goal-dock.cancel-goal-edit')} disabled={pending} onClick={cancel}><IconCloseOutline16 size={14} /></button>
      </> : <>
        {goal.phase === 'active' && !disarmed
          ? <button type="button" className="inline-flex items-center justify-center w-[28px] h-[28px] p-0 border-none rounded-full [corner-shape:round]! bg-transparent [color:var(--dsw-alias-label-tertiary)] cursor-pointer hover:not-disabled:bg-[var(--dsw-alias-interactive-bg-hover)] hover:not-disabled:[color:var(--dsw-alias-label-secondary)] focus-visible:[outline:2px_solid_var(--dsw-alias-label-tertiary)] focus-visible:-outline-offset-2 disabled:opacity-40 disabled:cursor-default" aria-label={tx('agent:goal-dock.pause-goal')} disabled={locked} onClick={() => void run({ action: 'pause' })}><IconPauseOutline16 size={14} /></button>
          : <button type="button" className="inline-flex items-center justify-center w-[28px] h-[28px] p-0 border-none rounded-full [corner-shape:round]! bg-transparent [color:var(--dsw-alias-label-tertiary)] cursor-pointer hover:not-disabled:bg-[var(--dsw-alias-interactive-bg-hover)] hover:not-disabled:[color:var(--dsw-alias-label-secondary)] focus-visible:[outline:2px_solid_var(--dsw-alias-label-tertiary)] focus-visible:-outline-offset-2 disabled:opacity-40 disabled:cursor-default" aria-label={tx('agent:goal-dock.resume-goal')} disabled={locked} onClick={() => void run({ action: 'resume' })}><IconPlayOutline16 size={14} /></button>}
        <button ref={objectiveButton} type="button" className="inline-flex items-center justify-center w-[28px] h-[28px] p-0 border-none rounded-full [corner-shape:round]! bg-transparent [color:var(--dsw-alias-label-tertiary)] cursor-pointer hover:not-disabled:bg-[var(--dsw-alias-interactive-bg-hover)] hover:not-disabled:[color:var(--dsw-alias-label-secondary)] focus-visible:[outline:2px_solid_var(--dsw-alias-label-tertiary)] focus-visible:-outline-offset-2 disabled:opacity-40 disabled:cursor-default" aria-label={tx('agent:goal-dock.edit-goal-objective')} disabled={locked || reading || goal.objective_deferred && !loadObjective} onClick={() => void open('objective')}><IconEditOutline16 size={14} /></button>
        <button ref={budgetButton} type="button" className="inline-flex items-center justify-center w-[28px] h-[28px] p-0 border-none rounded-full [corner-shape:round]! bg-transparent [color:var(--dsw-alias-label-tertiary)] cursor-pointer hover:not-disabled:bg-[var(--dsw-alias-interactive-bg-hover)] hover:not-disabled:[color:var(--dsw-alias-label-secondary)] focus-visible:[outline:2px_solid_var(--dsw-alias-label-tertiary)] focus-visible:-outline-offset-2 disabled:opacity-40 disabled:cursor-default" aria-label={tx('agent:goal-dock.edit-round-budget')} disabled={locked} onClick={() => void open('budget')}><BudgetGlyph /></button>
        <Menu className="flex" open={menu} onClose={() => setMenu(false)} align="end" items={[
          { id: 'block', label: tx('agent:goal-dock.block') },
          { id: 'complete', label: tx('agent:goal-dock.complete') },
        ]} onSelect={action => {
          setMenu(false);
          if (!locked && (action === 'block' || action === 'complete')) setConfirmation({ action, expected: goal.reference, reason: '' });
        }} anchor={<Button type="button" size="icon-xs" variant="ghost" className="rounded-full text-[var(--dsw-alias-label-tertiary)] sm:size-7" disabled={locked || reading} aria-label={tx('agent:goal-dock.more')} aria-haspopup="menu" aria-expanded={menu} onClick={() => setMenu(!menu)}><MoreHorizontalIcon className="size-4" aria-hidden="true"/></Button>}/>
      </>}</div>
    </div>
    {confirmation && <Modal open title={tx(confirmation.action === 'block' ? 'agent:goal-dock.block' : 'agent:goal-dock.complete')}
      closeLabel={tx('agent:goal-dock.cancel-goal-edit')} onClose={() => setConfirmation(undefined)}>
      <div className="flex flex-col gap-3 wrap-anywhere" data-coss-surface="">
        <p>{goal.objective}</p>
        {confirmation.action === 'block' ? <>
          <label htmlFor="goal-block-reason">{tx('agent:goal-dock.reason')}</label>
          <Textarea id="goal-block-reason" data-modal-autofocus="" disabled={locked || stale} value={confirmation.reason} onChange={event => setConfirmation({ ...confirmation, reason: event.target.value })}/>
        </> : <p>{tx('agent:goal-dock.terminal')}</p>}
        {stale && <p role="alert">{tx('commands:goal.changed')}</p>}
        <Button disabled={locked || stale || confirmation.action === 'block' && !confirmation.reason.trim()} onClick={confirm}>{tx(confirmation.action === 'block' ? 'agent:goal-dock.block' : 'agent:goal-dock.complete')}</Button>
      </div>
    </Modal>}
    {goal.phase === 'blocked' && goal.blocked_reason && <p className="m-0 pt-0 px-[12px] pb-[6px] text-[12px] leading-[18px] wrap-anywhere [color:var(--dsw-alias-label-tertiary)]">{tx('agent:goal-dock.blocked')}{' '}{goal.blocked_reason}</p>}
    {(goal.objective_deferred || goal.blocked_reason_deferred) && <p className="m-0 pt-0 px-[12px] pb-[6px] text-[12px] leading-[18px] wrap-anywhere [color:var(--dsw-alias-label-tertiary)]" role="status">{tx('common:activity.loading')}</p>}
    {error && <p className="m-0 pt-0 px-[12px] pb-[6px] text-[12px] leading-[18px] wrap-anywhere [color:var(--dsw-alias-label-tertiary)] [color:var(--dsw-alias-state-error-primary)]!" role="alert">{error}</p>}
    {locking && <p className="m-0 pt-0 px-[12px] pb-[6px] text-[12px] leading-[18px] wrap-anywhere [color:var(--dsw-alias-label-tertiary)]" role="status">{AWAITING[locking.kind]}</p>}
  </section>;
}
