import { MonitorIcon, MoonIcon, SunIcon } from 'lucide-react';
import {
  useConversationPreferences, TRANSCRIPT_MODES, COLLAPSE_TIMINGS, FOLDED_REPLIES, PERFORMANCE_USAGE_MODES,
  type TranscriptMode, type CollapseTiming, type FoldedReplies, type PerformanceUsageMode,
} from '../../conversation-preferences';
import { useInteractiveHtml } from '../../components/workbench-documents/html/preferences';
import { localeController } from '../../../locale/controller';
import { useTranslation } from '../../../locale/react';
import type { Theme } from '../../appearance';
import {
  NumberField, NumberFieldDecrement, NumberFieldGroup, NumberFieldIncrement, NumberFieldInput,
} from '@/components/ui/number-field';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import { Switch } from '@/components/ui/switch';
import { Choice } from '../primitives/aria';
import { useBusyEnter } from '../../composer/preferences';
import { SettingsPageShell, SettingsGroup, SettingsRow } from '../../../presentation/settings/SettingsPageShell';
import { PageRefreshButton } from '../ScopeToolbar';

const themeOptions = [
  { id: 'light' as const, icon: SunIcon, key: 'settings:copy.light' as const },
  { id: 'dark' as const, icon: MoonIcon, key: 'settings:copy.dark' as const },
  { id: 'system' as const, icon: MonitorIcon, key: 'settings:appearance.system' as const },
];

/** The General product page.
 *
 * It holds the client-owned preferences, and only those that actually exist
 * today. Appearance, Language and busy-state sending are owned by this
 * browser client: it is deliberately not persisted as native configuration
 * merely to make ownership look uniform across the six pages, and no
 * preference is invented here to make the page look fuller than it is.
 *
 * Because everything here is client-owned rather than authored by a native
 * source, a Workspace has no General page at all — see `settingsPages`. Every
 * gesture writes its store directly, matching how DSH, pi-web and ZCode apply
 * scalar preferences: there is no staged draft and no Save affordance. */
export function GeneralPage({ theme, setTheme }: { theme: Theme; setTheme?: (theme: Theme) => void }) {
  const tx = useTranslation();
  const [busyEnter, busyEnterStore] = useBusyEnter();
  const [interactiveHtml, setInteractiveHtml] = useInteractiveHtml();
  const [preferences, preferenceStore] = useConversationPreferences();

  return <SettingsPageShell title={tx('settings:general-page.general')} toolbar={<PageRefreshButton />}>
    <SettingsGroup title={tx('settings:general-page.appearance')}>
      <SettingsRow
        label={tx('settings:general-page.appearance')}
        control={
          <SegmentedControl role="group" aria-label={tx('settings:general-page.appearance')} size="sm" className="rounded-lg p-1">
            {themeOptions.map(({ id, icon: Icon, key }) => (
              <SegmentedControlItem
                key={id}
                type="button"
                aria-pressed={theme === id}
                onClick={() => setTheme?.(id)}
              >
                <Icon className="size-3.5" aria-hidden="true" />
                <span>{tx(key)}</span>
              </SegmentedControlItem>
            ))}
          </SegmentedControl>
        }
      />
      <SettingsRow label={tx('settings:copy.language')}
        control={<Choice hideLabel label={tx('settings:copy.language')} value={tx.locale}
          options={[['en', 'English'], ['zh', '中文']]} onChange={locale => localeController.setLocale(locale as 'en' | 'zh')} />} />
    </SettingsGroup>
    <SettingsGroup title={tx('settings:general-page.conversation')}>
      <SettingsRow label={tx('settings:general-page.font-size')} description={tx('settings:general-page.font-description')}
        control={
          <div className="inline-flex items-center gap-2">
            <NumberField
              size="sm"
              min={10}
              max={22}
              step={1}
              value={preferences.fontSize}
              onValueChange={next => {
                if (next !== null && Number.isFinite(next)) preferenceStore.update({ fontSize: next });
              }}
            >
              <NumberFieldGroup>
                <NumberFieldDecrement
                  aria-label={tx('settings:general-page.font-decrease')}
                  disabled={preferences.fontSize <= 10}
                />
                <NumberFieldInput aria-label={tx('settings:general-page.font-size')} className="w-11" />
                <NumberFieldIncrement
                  aria-label={tx('settings:general-page.font-increase')}
                  disabled={preferences.fontSize >= 22}
                />
              </NumberFieldGroup>
            </NumberField>
            <span className="text-[13px] text-muted-foreground">{tx('settings:general-page.font-unit')}</span>
          </div>
        } />
      <SettingsRow label={tx('settings:general-page.work-details')} description={tx('settings:general-page.work-description')}
        control={<Choice hideLabel label={tx('settings:general-page.work-details')} value={preferences.transcriptMode}
          options={TRANSCRIPT_MODES.map(mode => [mode, tx(`settings:general-page.${mode}`)] as const)}
          onChange={(transcriptMode: TranscriptMode) => preferenceStore.update({ transcriptMode })} />} />
      <SettingsRow label={tx('settings:general-page.collapse-timing')} description={tx('settings:general-page.collapse-timing-description')}
        control={<Choice hideLabel label={tx('settings:general-page.collapse-timing')} value={preferences.collapseTiming}
          options={COLLAPSE_TIMINGS.map(timing => [timing, tx(timing === 'next-input' ? 'settings:general-page.collapse-next-input' : 'settings:general-page.collapse-completion')] as const)}
          onChange={(collapseTiming: CollapseTiming) => preferenceStore.update({ collapseTiming })} />} />
      {/* Nothing is folded in Fully expanded, so the folded-reply choice has no
          effect there and is not offered. */}
      {preferences.transcriptMode !== 'verbose' && <SettingsRow label={tx('settings:general-page.folded-replies')} description={tx('settings:general-page.folded-replies-description')}
        control={<Choice hideLabel label={tx('settings:general-page.folded-replies')} value={preferences.foldedReplies}
          options={FOLDED_REPLIES.map(mode => [mode, tx(mode === 'final' ? 'settings:general-page.folded-replies-final' : 'settings:general-page.folded-replies-all')] as const)}
          onChange={(foldedReplies: FoldedReplies) => preferenceStore.update({ foldedReplies })} />} />}
      <SettingsRow label={tx('settings:general-page.performance-usage')} description={tx('settings:general-page.performance-usage-description')}
        control={<Choice hideLabel label={tx('settings:general-page.performance-usage')} value={preferences.performanceUsage}
          options={PERFORMANCE_USAGE_MODES.map(mode => [mode, tx(mode === 'compact' ? 'settings:general-page.performance-compact' : 'settings:general-page.performance-detailed')] as const)}
          onChange={(performanceUsage: PerformanceUsageMode) => preferenceStore.update({ performanceUsage })} />} />
      <SettingsRow label={tx('settings:general-page.coding-view')} description={tx('settings:general-page.coding-description')}
        control={<Switch aria-label={tx('settings:general-page.coding-view')} checked={preferences.codingView} onCheckedChange={codingView => preferenceStore.update({ codingView })} />} />
      <SettingsRow label={tx('artifacts:workbench.html-interactive')} description={tx('artifacts:workbench.html-description')}
        control={<Choice hideLabel label={tx('artifacts:workbench.html-interactive')} value={interactiveHtml ? 'on' : 'off'}
          options={[['on', tx('artifacts:workbench.html-enabled')], ['off', tx('artifacts:workbench.html-static')]]}
          onChange={value => setInteractiveHtml(value === 'on')} />} />
      <SettingsRow label={tx('settings:general-page.busy-enter')} description={tx('settings:general-page.busy-enter-description')}
        control={<Choice hideLabel label={tx('settings:general-page.busy-enter')} value={busyEnter}
          options={[['queue', tx('settings:general-page.busy-enter-queue')], ['steer', tx('agent:submission.immediate')]]}
          onChange={next => busyEnterStore.setBusyEnter(next)} />} />
    </SettingsGroup>
  </SettingsPageShell>;
}
