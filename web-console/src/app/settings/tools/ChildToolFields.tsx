import { useState } from 'react';
import type { ChildPlugins, ToolSelectionDocument, WorkflowAgentChoices } from '../../../../../protocol/app-server/v91';
import { Button } from '@/components/ui/button';
import { useTranslation } from '../../../locale/react';
import { ExtensionFields, StatusFields } from '../extensions/NativeExtensions';
import { Choice } from '../primitives/aria';
import { BuiltinFields, DerivedFields, ModeField } from './ToolFields';

/** Copy only the child-supported selection. Credentials, permission policy,
 * extension composition and bindings belong to separate documents. */
function childSelection({ builtin, codemode, sources, derived }: ToolSelectionDocument): ToolSelectionDocument {
  const { agents: _agents, ...preferences } = derived ?? {};
  return structuredClone({ builtin, codemode, sources, derived: preferences });
}

export function ChildToolFields({ resources, profile, value, change, todo }: {
  resources?: Pick<WorkflowAgentChoices, 'main' | 'agents'> | null; profile?: string; value: ToolSelectionDocument;
  change: (next: ToolSelectionDocument) => void; todo?: boolean;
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
  const cleared: ToolSelectionDocument = { codemode: value.codemode ?? 'on', builtin: {}, sources: {}, derived: {} };
  return <div className="grid min-w-0 gap-3">
    <div className="flex flex-wrap items-end gap-2">
      {copy && <>
        <Choice label={tx('settings:tools-page.from')} value={from ?? ''} onChange={setSelected}
          options={[...choices.keys()].map(name => [name, name || tx('resources:source-policy.root')] as const)} />
        <Button type="button" size="coss-sm" variant="outline" onClick={() => change(childSelection(copy))}>{tx('settings:tools-page.copy')}</Button>
      </>}
      <Button type="button" size="coss-sm" variant="outline" onClick={() => change(cleared)}>{tx('resources:subagents.clear-tools')}</Button>
      <Button type="button" size="coss-sm" variant="outline" onClick={() => change({ ...cleared,
        builtin: { read: 'direct', grep: 'direct', find: 'direct', ls: 'direct' },
      })}>{tx('settings:tools-page.preset')}</Button>
    </div>
    <p className="m-0 text-xs text-muted-foreground">{tx('settings:tools-page.copy-help')}</p>
    <ModeField value={value.codemode ?? 'on'} change={codemode => change({ ...value, codemode })} />
    <fieldset className="m-0 min-w-0 border-0 p-0">
      <legend className="mb-2 text-sm font-medium">{tx('settings:extension-detail.native-tools')}</legend>
      <BuiltinFields child value={value.builtin ?? {}} change={builtin => change({ ...value, builtin })} />
    </fieldset>
    <fieldset className="m-0 min-w-0 border-0 p-0">
      <legend className="mb-2 text-sm font-medium">{tx('settings:tools-page.derived')}</legend>
      <DerivedFields child value={value.derived ?? {}} change={derived => change({ ...value, derived })} />
    </fieldset>
    <p className="m-0 text-xs text-muted-foreground">{tx('settings:tools-page.independent')}
      {value.codemode !== 'off' && <code>{/* i18n-raw: native tool name */ ' codemode'}</code>}{todo && <code>{/* i18n-raw: native tool name */ ' todo_write'}</code>}
    </p>
  </div>;
}

export function ChildExtensionFields({ value, change }: { value: ChildPlugins; change: (next: ChildPlugins) => void }) {
  const tx = useTranslation();
  return <>
    <ExtensionFields id="todo" label={tx('resources:subagents.feature-todo')} value={value.todo ?? {}}
      change={todo => change({ ...value, todo })} />
    <StatusFields label={tx('resources:subagents.feature-agent_status')} value={value.agent_status ?? {}}
      change={agent_status => change({ ...value, agent_status })} />
  </>;
}
