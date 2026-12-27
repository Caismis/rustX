/* Copyright (c) 2026 DeepSeek. MIT. Adapted resource controls; see PROVENANCE.md. */
import { useState } from 'react';
import type { McpWrite, SourceSettings, SourceScope, WorkflowToolChoice } from '../../../../../protocol/app-server/v105';
import { Switch } from '@/components/ui/switch';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Modal } from '../../../presentation/primitives/Modal';
import { useTranslation } from '../../../locale/react';
import { UnitOutcomeNotice, useUnitEditing } from '../../settings/forms/bridge';
import { Choice, Toggle } from '../../settings/primitives/aria';
import { ConfigUnavailable } from '../../settings/forms/ConfigUnavailable';
import { useMcpCatalog, type McpCatalog } from '../../tool-catalog';
import { FailedIntentRecovery } from './ResourceAvailability';
import { ResourceChoices } from '../subagents/ScopedChoices';
import { CatalogLoader, type SourceCatalogRead } from './SourcePolicyFields';

export type QuickPolicy = { open: boolean; close: () => void; valid?: boolean };
type Access = { selection?: string[] | null; resources?: boolean };
type Options = readonly (Pick<WorkflowToolChoice, 'name' | 'icons'> & {description?: string})[];

export function McpAccess({ value, change, tools, catalog, disabled, global }: {
  value: Access; change: (next: Access) => void; tools?: Options; catalog?: SourceCatalogRead; disabled?: boolean; global?: Access;
}) {
  const tx = useTranslation();
  const [raw, setRaw] = useState('');
  const exact = value.selection;
  const label = tx('resources:source-policy.tool-scope');
  return <fieldset disabled={disabled} className="m-0 grid min-w-0 gap-3 border-0 p-0">
    <Choice label={label} value={exact ? 'exact' : 'all'} disabled={disabled}
      options={[[ 'all', tx('resources:source-policy.all') ], ['exact', tx('resources:mcp.selected')]]}
      onChange={mode => change({ ...value, selection: mode === 'all' ? undefined : [] })} />
    {exact && <>
      <div className="flex items-center gap-2">
        <Input aria-label={tx('resources:plugins.raw-tool')} placeholder={tx('resources:plugins.raw-tool')}
          value={raw} onChange={event => setRaw(event.target.value)} />
        <Button type="button" variant="outline" disabled={!raw.trim() || exact.includes(raw) || (!!global?.selection && !global.selection.includes(raw))}
          onClick={() => { change({ ...value, selection: [...exact, raw] }); setRaw(''); }}>
          {tx('settings:extensions-page.add')}
        </Button>
      </div>
      <CatalogLoader catalog={catalog} tools={tools}>{listed => {
        const names = new Map(listed?.map(option => [option.name, option]));
        for (const name of [...global?.selection ?? [], ...exact]) if (!names.has(name)) names.set(name, { name });
        const options = [...names.values()].filter(tool => !global?.selection || global.selection.includes(tool.name) || exact.includes(tool.name));
        return <>
          <span className="text-xs text-muted-foreground">{tx('resources:source-policy.exact-count', { count: exact.length })}</span>
          {!!options.length && <ResourceChoices compactTools label={label} options={options} selected={exact}
            change={selection => change({ ...value, selection })} />}
        </>;
      }}</CatalogLoader>
    </>}
    <Toggle label={tx('resources:source-policy.resources')} checked={!!value.resources}
      disabled={disabled || (!!global && !global.resources)} onChange={resources => change({ ...value, resources })} />
  </fieldset>;
}

export function AvailabilityDetail({ source, scope, name, mcpCatalog, quick, definitionOwner = scope }: {
  source: SourceSettings; scope: SourceScope; name: string; mcpCatalog?: McpCatalog; definitionOwner?: SourceScope; quick: QuickPolicy;
}) {
  const tx = useTranslation();
  const catalog = useMcpCatalog(mcpCatalog, scope, name, definitionOwner);
  const view = scope === 'user' ? source.user_mcp : source.workspace_mcp;
  const authored = view?.authored && Object.hasOwn(view.authored, name) ? view.authored[name] : undefined;
  const inherited = scope !== definitionOwner;
  const global = inherited ? source.user_mcp.authored?.[name]?.definition : undefined;
  const blank: McpWrite = { definition: { inherit: true, resources: !!global?.resources }, retained_env: [], retained_headers: [] };
  const unit = useUnitEditing<McpWrite>({
    authored, blank, mcpRestriction: inherited, revision: view?.revision ?? '',
    mutation: authored => ({ kind: 'mcp', id: name, authored }),
  });
  if (!view?.authored || (inherited ? !global || authored && !authored.definition.inherit : !authored)) return <ConfigUnavailable />;
  const value = unit.draft ? unit.displayed : authored ?? blank;
  const saving = unit.busy || unit.awaitingObservation;
  const blocked = unit.draft || unit.reviewNeeded || !unit.writable || !unit.admitted || saving;
  const apply = (patch: Partial<McpWrite['definition']>) => unit.apply({ ...value, definition: { ...value.definition, ...patch } });
  const feedback = <>
    {saving && <p role="status" className="m-0 text-xs text-muted-foreground">{tx('settings:catalog.saving')}</p>}
    <FailedIntentRecovery unit={unit} />
    <UnitOutcomeNotice title={name} outcome={unit.outcome} />
  </>;
  return <div className="flex min-w-0 flex-wrap items-center justify-end gap-1.5" aria-busy={saving}>
    <Switch aria-label={tx('settings:catalog.enable', { name })} checked={!global?.paused && !value.definition.paused}
      disabled={blocked || global?.paused || quick.valid === false}
      onCheckedChange={checked => apply({ paused: !checked })} />
    {quick.open ? <Modal open title={name} closeLabel={tx('workflows:dialog.close')} onClose={quick.close}>
      <div className="grid min-w-0 gap-4">
        {inherited && (authored
          ? <Button type="button" variant="outline" size="sm" disabled={blocked} onClick={() => unit.submit(true)}>{tx('resources:source-policy.inherit')}</Button>
          : <span className="text-xs text-muted-foreground">{tx('resources:source-policy.inherits')}</span>)}
        <McpAccess value={value.definition} global={global} change={apply} disabled={blocked} catalog={catalog} />
        {feedback}
      </div>
    </Modal> : feedback}
  </div>;
}
