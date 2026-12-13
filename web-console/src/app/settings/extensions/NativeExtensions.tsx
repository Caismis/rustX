import { useTranslation } from '../../../locale/react';
import type {
  AgentStatusExtensionDocument, SourceScope, SourceSettings, ToolExtensionDocument,
} from '../../../../../protocol/app-server/v91';
import { ExposurePreference } from '../tools/ToolFields';
import { UnitForm } from '../forms/bridge';
import { TextField } from '../forms/controls';
import { Advanced, Choice, Toggle } from '../primitives/aria';
import { sourceView } from '../projection';
import { ConfigUnavailable } from '../forms/ConfigUnavailable';

const provided = {
  todo: ['todo_write'],
  goal: ['get_goal', 'create_goal', 'update_goal'],
  scheduler: ['schedule_create', 'schedule_edit', 'schedule_list', 'schedule_view'],
};

export function ExtensionFields({ id, label, value, change }: {
  id: keyof typeof provided; label: string; value: ToolExtensionDocument; change: (next: ToolExtensionDocument) => void;
}) {
  const tx = useTranslation();
  const defaultExposure = id === 'todo' ? tx('resources:source-policy.direct') : tx('resources:source-policy.code_mode');
  return <div className="grid gap-2">
    <Toggle label={label} checked={value.enabled ?? false} onChange={enabled => change({ ...value, enabled })} />
    <p className="m-0 text-xs text-muted-foreground">{tx('settings:tools-page.provides')} <code>{provided[id].join(', ')}</code></p>
    <ExposurePreference label={tx('settings:tools-page.exposure', { name: label })} value={value.exposure}
      fallback={tx('settings:tools-page.default', { value: defaultExposure })}
      change={exposure => {
        const next = { ...value };
        if (exposure) next.exposure = exposure;
        else delete next.exposure;
        change(next);
      }} />
  </div>;
}
export function NativeExtensions({ source, scope, revision }: { source: SourceSettings; scope: SourceScope; revision?: string }) {
  const tx = useTranslation();
  if (revision === undefined) return <ConfigUnavailable />;
  const plugins = sourceView(source, scope)?.authored?.agent?.plugins;
  return <section aria-label={tx('settings:native-extensions.native-extensions')}>

    {(['todo', 'goal', 'scheduler'] as const).map(id => (
      <UnitForm<ToolExtensionDocument> key={id} immediate title={tx(`settings:native-extensions.${id}-extension`)}
        authored={plugins?.[id] ?? undefined} blank={{}} revision={revision}
        mutation={authored => ({ kind: 'config', mutation: { unit: id, authored } })}>
        {(value, change) => <ExtensionFields id={id} label={tx(`settings:native-extensions.enable-${id}`)} value={value} change={change} />}
      </UnitForm>
    ))}

    <UnitForm<AgentStatusExtensionDocument> immediate title={tx('settings:native-extensions.agent-status-extension')} authored={plugins?.agent_status ?? undefined} blank={{}} revision={revision}
      mutation={authored => ({ kind: 'config', mutation: { unit: 'agent_status', authored } })}>
      {(value, change) => <StatusFields value={value} change={change} />}
    </UnitForm>
  </section>;
}
// The page provides the group heading; the sections inside are the units.

export function StatusFields({ value, change, label }: { label?: string; value: AgentStatusExtensionDocument; change: (value: AgentStatusExtensionDocument) => void }) {
  const tx = useTranslation();
  return <>
    <Toggle label={label ?? tx('settings:native-extensions.enable-agent-status')} checked={value.enabled ?? false} onChange={enabled => change({ ...value, enabled })} />
    <Advanced title={tx('settings:native-extensions.status-contributors')}>
      <Choice label={tx('settings:native-extensions.time-contributor')} value={value.time?.enabled === undefined ? '' : String(value.time.enabled)}
        options={[['', tx('settings:copy.native-default')], ['true', tx('settings:copy.on')], ['false', tx('settings:copy.off')]]}
        onChange={next => change({ ...value, time: { ...value.time, enabled: next === '' ? undefined : next === 'true' } })} />
      <TextField label={tx('settings:native-extensions.time-zone-iana')} value={value.time?.timezone ?? ''}
        change={timezone => change({ ...value, time: { ...value.time, timezone: timezone || null } })} />
      <Choice label={tx('settings:native-extensions.background-contributor')} value={value.background?.enabled === undefined ? '' : String(value.background.enabled)}
        options={[['', tx('settings:copy.native-default')], ['true', tx('settings:copy.on')], ['false', tx('settings:copy.off')]]}
        onChange={next => change({ ...value, background: { ...value.background, enabled: next === '' ? undefined : next === 'true' } })} />
    </Advanced>
  </>;
}
