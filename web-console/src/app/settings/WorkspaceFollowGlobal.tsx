import { useCallback, useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import type { SourceMutation, SourceScope } from '../../../../protocol/app-server/v104';
import { useTranslation } from '../../locale/react';
import { Button } from '@/components/ui/button';
import { Switch } from '@/components/ui/switch';
import { SettingsGroup, SettingsRow } from '../../presentation/settings/SettingsPageShell';
import { settingsContentCss } from '../../presentation/settings/settingsContentCss';
import { FollowingGlobalContext } from './primitives/following-global';
import { usePageTransaction } from './forms/bridge';
import { useSettingsActor } from './machines/react';
import type { RevisionSelector } from './projection';

type UnitDraftMap = Record<string, {
  getSnapshot(): { context: { draft: unknown; selector: RevisionSelector } };
  subscribe(listener: () => void): { unsubscribe(): void };
}>;

function hasDraftForUnits(unitsMap: UnitDraftMap, units?: readonly string[]): boolean {
  if (!units?.length) return false;
  return Object.values(unitsMap).some(ref => {
    const snap = ref.getSnapshot().context;
    return snap.draft !== undefined
      && snap.selector.kind === 'config'
      && snap.selector.unit !== undefined
      && units.includes(snap.selector.unit);
  });
}

/** Top-of-module switch on Workspace Settings pages controlling whether this
 * section inherits User (global) settings cleanly (`rustx.toml` overrides
 * omitted) or opens section fields for workspace-specific customization.
 *
 * While following, the section's editors stay visible but read-only: each one
 * already displays the native effective value and its native origin, with
 * write-only secrets never projected. A staged removal hides them instead,
 * because the current projection still shows the overrides it will remove. */
export function WorkspaceFollowGlobal({
  scope,
  hasOverrides,
  authoredRemovals,
  units,
  children,
}: {
  scope: SourceScope;
  hasOverrides: boolean;
  authoredRemovals: readonly SourceMutation[];
  units?: readonly string[];
  children: ReactNode;
}) {
  const tx = useTranslation();
  const actor = useSettingsActor();
  const page = usePageTransaction();
  const unitsRef = useRef(units);
  unitsRef.current = units;

  const subscribe = useCallback((notify: () => void) => {
    if (scope !== 'workspace' || !unitsRef.current?.length) return () => {};
    const childSubs = new Map<string, { unsubscribe(): void }>();
    const syncChildren = () => {
      const current = actor.getSnapshot().context.units as UnitDraftMap;
      for (const [id, sub] of childSubs) {
        if (!(id in current)) { sub.unsubscribe(); childSubs.delete(id); }
      }
      for (const [id, ref] of Object.entries(current)) {
        if (!childSubs.has(id)) childSubs.set(id, ref.subscribe(notify));
      }
    };
    syncChildren();
    const rootSub = actor.subscribe(() => {
      syncChildren();
      notify();
    });
    return () => {
      rootSub.unsubscribe();
      for (const sub of childSubs.values()) sub.unsubscribe();
      childSubs.clear();
    };
  }, [actor, scope]);

  const hasUnitDraft = useSyncExternalStore(
    subscribe,
    () => scope === 'workspace' && hasDraftForUnits(actor.getSnapshot().context.units as UnitDraftMap, unitsRef.current),
    () => false,
  );

  const [customized, setCustomized] = useState(hasOverrides || hasUnitDraft);
  const [confirmingReset, setConfirmingReset] = useState(false);
  const prevContext = useRef({ actor, hasOverrides });

  useEffect(() => {
    if (prevContext.current.actor !== actor || prevContext.current.hasOverrides !== hasOverrides) {
      prevContext.current = { actor, hasOverrides };
      setCustomized(hasOverrides || hasUnitDraft);
      return;
    }
    if (hasUnitDraft) setCustomized(true);
  }, [actor, hasOverrides, hasUnitDraft]);

  const conflict = page?.conflict;
  useEffect(() => {
    if (conflict) setCustomized(true);
  }, [conflict]);

  const failures = page?.resetFailures ?? [];
  const reviewRequired = failures.some(failure => failure.kind !== 'rejected');

  const groupRef = useRef<HTMLDivElement>(null);
  const wasConfirming = useRef(false);
  useEffect(() => {
    if (scope !== 'workspace') return;
    if (confirmingReset && !wasConfirming.current) {
      groupRef.current?.querySelector<HTMLElement>('[data-confirm-cancel]')?.focus();
    }
    if (!confirmingReset && wasConfirming.current) {
      groupRef.current?.querySelector<HTMLElement>('[role="switch"]')?.focus();
    }
    wasConfirming.current = confirmingReset;
  }, [scope, confirmingReset]);

  if (scope !== 'workspace') return <>{children}</>;

  const clearing = !!page && (page.saving || !page.writeReady);
  const reviewReset = () => {
    page?.abandonModuleReset();
    setCustomized(true);
    groupRef.current?.querySelector<HTMLElement>('[role="switch"]')?.focus();
  };
  const following = !customized || (page?.moduleResetPending === true && !conflict);
  const description = following
    ? hasOverrides
      ? tx('settings:workspace.follow-global.pending-reset')
      : tx('settings:workspace.follow-global.desc-following')
    : tx('settings:workspace.follow-global.desc-custom');

  return (
    <>
      <div ref={groupRef}>
      <SettingsGroup>
        <SettingsRow
          label={tx('settings:workspace.follow-global.title')}
          description={description}
          control={
            <Switch
              aria-label={tx('settings:workspace.follow-global.title')}
              checked={following}
              readOnly={clearing}
              aria-disabled={clearing || undefined}
              className="aria-disabled:cursor-wait aria-disabled:opacity-64"
              onCheckedChange={nextFollow => {
                if (nextFollow) {
                  if ((hasOverrides && authoredRemovals.length > 0) || hasUnitDraft) { setConfirmingReset(true); return; }
                  page?.discardDrafts();
                  setCustomized(false);
                } else {
                  setConfirmingReset(false);
                  page?.abandonModuleReset();
                  setCustomized(true);
                }
              }}
            />
          }
        />
        {confirmingReset && (
          <SettingsRow
            label={tx('settings:workspace.follow-global.confirm-reset')}
            control={
              <>
                <Button variant="ghost" size="sm" data-confirm-cancel onClick={() => setConfirmingReset(false)}>{tx('settings:aria.cancel')}</Button>
                <Button variant="destructive" size="sm" disabled={clearing} onClick={() => {
                  setConfirmingReset(false);
                  if (hasOverrides && authoredRemovals.length > 0 && page) {
                    page.resetModule(authoredRemovals);
                  } else {
                    page?.discardDrafts();
                    setCustomized(false);
                  }
                }}>{tx('settings:workspace.follow-global.confirm-clear')}</Button>
              </>
            }
          />
        )}
        {conflict && (
          <SettingsRow
            label={tx('settings:unsaved.save-conflict')}
            control={
              <>
                <Button variant="ghost" size="sm" onClick={conflict.adopt}>{tx('settings:unsaved.adopt-latest')}</Button>
                <Button variant="ghost" size="sm" onClick={conflict.retry}>{tx('settings:bridge.retry-save')}</Button>
              </>
            }
          />
        )}
        {failures.length > 0 && (
          <SettingsRow
            label={<span role="alert">{failures.map(failure => (
              <span key={failure.id} className="block">{failure.label} · {failure.kind === 'uncertain'
                ? tx('settings:workspace.follow-global.unknown')
                : failure.kind === 'conflict' ? tx('settings:unsaved.save-conflict')
                  : `${tx('settings:bridge.was-not-saved')} ${failure.detail}`}</span>
            ))}</span>}
            control={
              <>
                <Button variant="ghost" size="sm" disabled={clearing} onClick={reviewReset}>
                  {tx(reviewRequired ? 'settings:workspace.follow-global.review' : 'settings:workspace.follow-global.keep-custom')}
                </Button>
                {failures.some(failure => failure.kind === 'rejected') && (
                  <Button variant="ghost" size="sm" disabled={clearing} onClick={page?.retryModuleReset}>{tx('settings:aria.retry')}</Button>
                )}
              </>
            }
          />
        )}
      </SettingsGroup>
      </div>
      {!following ? children
        : hasOverrides ? null
          : <fieldset disabled data-following-global className="m-0 min-w-0 border-0 p-0">
            <legend className={settingsContentCss.visuallyHidden}>{tx('settings:workspace.follow-global.effective')}</legend>
            <FollowingGlobalContext.Provider value>{children}</FollowingGlobalContext.Provider>
          </fieldset>}
    </>
  );
}
