import { useState } from 'react';
import type { NamedAgentProfileDocument, ToolSelectionDocument, WorkflowAgentChoices } from '../../../../../protocol/app-server/v97';
import { Button } from '@/components/ui/button';
import { useTranslation } from '../../../locale/react';
import { Choice, Toggle } from '../primitives/aria';
import { TextField } from '../forms/controls';
import { NativeFields, ModeField } from './ToolFields';

/** Copy only the child-supported selection. Credentials, permission policy,
 * context and bindings belong to separate documents. */
function childSelection({ native, mode, sources }: ToolSelectionDocument): ToolSelectionDocument {
  const { goal: _goal, scheduler: _scheduler, ...allowed } = native ?? {};
  return structuredClone({ native: allowed, mode, sources });
}

export function ChildToolActions({ resources, profile, value, change }: {
  resources?: Pick<WorkflowAgentChoices, 'main' | 'agents'> | null; profile?: string; value: ToolSelectionDocument;
  change: (next: ToolSelectionDocument) => void;
}) {
  const tx = useTranslation();
  const choices = new Map<string, ToolSelectionDocument>();
  if (resources?.main) choices.set('', resources.main);
  for (const [name, selection] of Object.entries(resources?.agents ?? {})) {
    if (name !== profile) choices.set(name, selection);
  }
  const [selected, setSelected] = useState('');
  const from = choices.has(selected) ? selected : choices.keys().next().value;
  const copy = from === undefined ? undefined : choices.get(from);
  const cleared: ToolSelectionDocument = { mode: value.mode ?? 'hybrid', native: {}, sources: {} };
  return <div className="grid min-w-0 gap-3">
    <div className="flex flex-wrap items-end gap-2">
      {copy && <>
        <Choice label={tx('settings:tools-page.from')} value={from ?? ''} onChange={setSelected}
          options={[...choices.keys()].map(name => [name, name || tx('resources:source-policy.root')] as const)} />
        <Button type="button" size="sm" variant="outline" onClick={() => change(childSelection(copy))}>{tx('settings:tools-page.copy')}</Button>
      </>}
      <Button type="button" size="sm" variant="outline" onClick={() => change(cleared)}>{tx('resources:subagents.clear-tools')}</Button>
      <Button type="button" size="sm" variant="outline" onClick={() => change({ ...cleared,
        native: { read: 'direct', grep: 'direct', find: 'direct', ls: 'direct' },
      })}>{tx('settings:tools-page.preset')}</Button>
    </div>
    <p className="m-0 text-xs text-muted-foreground">{tx('settings:tools-page.copy-help')}</p>
  </div>;
}

export function ChildToolFields(props: Parameters<typeof ChildToolActions>[0]) {
  const { value, change } = props;
  return <div className="grid min-w-0 gap-3">
    <ChildToolActions {...props} />
    <ModeField value={value.mode ?? 'hybrid'} change={mode => change({ ...value, mode })} />
    <NativeFields mode={value.mode ?? 'hybrid'} value={value.native ?? {}} change={native => change({ ...value, native })} />
  </div>;
}

type Context = NonNullable<NamedAgentProfileDocument['context']>;
export function ContextFields({ value, change }: { value: Context; change: (next: Context) => void }) {
  const tx = useTranslation();
  return <>
    <Toggle label={tx('settings:native-extensions.time-contributor')} checked={value.time?.enabled ?? false}
      onChange={enabled => change({ ...value, time: { ...value.time, enabled } })} />
    <TextField label={tx('settings:native-extensions.time-zone-iana')} value={value.time?.timezone ?? ''}
      change={timezone => change({ ...value, time: { ...value.time, timezone: timezone || null } })} />
  </>;
}
