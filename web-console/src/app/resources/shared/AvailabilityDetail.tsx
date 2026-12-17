/* Copyright (c) 2026 DeepSeek. MIT. Adapted resource controls; see PROVENANCE.md. */
import type { SourcePolicyDocument, SourceSettings, SourceScope, WorkflowToolChoice } from '../../../../../protocol/app-server/v97';
import { mcpCss } from '../mcp/mcpCss';
import { useRef } from 'react';
import { Switch } from '@/components/ui/switch';
import { Modal } from '../../../presentation/primitives/Modal';

import { Button } from '@/components/ui/button';
import { useTranslation } from '../../../locale/react';
import { toolSourceId } from '../../settings/capability';
import { UnitOutcomeNotice, UnitReset, useUnitEditing } from '../../settings/forms/bridge';
import { ConfigUnavailable } from '../../settings/forms/ConfigUnavailable';
import { observedResult, observedResultLabel, unitApplication } from '../../settings/projection';
import { useMcpCatalog, type McpCatalog } from '../../tool-catalog';
import { FailedIntentRecovery } from './ResourceAvailability';
import { disabledSourcePolicy, SourcePolicyFields, type SourceCatalogRead } from './SourcePolicyFields';

export type QuickPolicy = { open: boolean; close: () => void; valid?: boolean };

export function AvailabilityDetail({ source, scope, revision, family, name, tools, catalog, mcpCatalog, quick, definitionOwner = scope }: {
  source: SourceSettings; scope: SourceScope; revision?: string; family: 'mcp' | 'managed_python'; name: string;
  tools?: readonly WorkflowToolChoice[]; catalog?: SourceCatalogRead; mcpCatalog?: McpCatalog; definitionOwner?: SourceScope; quick?: QuickPolicy;
}) {
  const read = useMcpCatalog(mcpCatalog, scope, name, definitionOwner);
  if (revision === undefined) return <ConfigUnavailable />;
  return <RootSourcePolicy source={source} scope={scope} revision={revision} id={toolSourceId(family, name)}
    serverPage={!quick && family === 'mcp'} quick={quick} definitionOwner={definitionOwner} tools={tools} catalog={catalog ?? read} />;
}

function RootSourcePolicy({ source, scope, revision, id, definitionOwner, tools, catalog, quick, serverPage }: {
  source: SourceSettings; scope: SourceScope; revision: string; id: string; definitionOwner: SourceScope; quick?: QuickPolicy; serverPage: boolean;
  tools?: readonly WorkflowToolChoice[]; catalog?: SourceCatalogRead;
}) {
  const tx = useTranslation();
  const authoredSources = (scope === 'user' ? source.user : source.workspace)?.authored?.agent?.tools?.sources;
  const authored = authoredSources && Object.hasOwn(authoredSources, id) ? authoredSources[id] : undefined;
  const resolved = source.resolved?.agent?.tools?.sources;
  const effective = resolved && Object.hasOwn(resolved, id) ? resolved[id] : undefined;
  const unit = useUnitEditing<SourcePolicyDocument>({
    authored, blank: disabledSourcePolicy, revision,
    mutation: authored => ({ kind: 'config', mutation: { unit: 'source_tools', id, authored } }),
  });
  const saving = unit.busy || unit.awaitingObservation;
  const blocked = unit.draft || unit.reviewNeeded || !unit.writable || !unit.admitted || unit.busy;
  const application = observedResult(unitApplication(source.application, 'capabilities'));
  const inheritance = scope === 'workspace' && !unit.authoredPresent;
  const agent = tx('resources:source-policy.root');
  const scopeLabel = (owner: SourceScope) => tx(owner === 'user' ? 'resources:scope.global' : 'resources:scope.workspace');
  const policy = (unit.draft ? unit.displayed : authored ?? effective) ?? disabledSourcePolicy;
  const enabled = policy.exposure !== 'disabled';
  const lastExposure = useRef<Exclude<SourcePolicyDocument['exposure'], 'disabled'>>('direct');
  const reset = unit.authoredPresent && (
    <Button type="button" variant={serverPage ? "ghost" : "outline"} size="sm" disabled={blocked} onClick={() => unit.submit(true)}>
      {tx(scope === 'workspace' ? 'resources:source-policy.inherit' : 'resources:source-policy.remove')}
    </Button>
  );
  const fields = (
      <section className="grid gap-2 min-w-0" aria-label={tx('resources:mcp.availability')} aria-busy={saving}>
        {serverPage && <div className="grid gap-1">
          <div className={mcpCss.permissionHeading}>
            <h3 className={mcpCss.permissionTitle}>{tx('resources:mcp.access')}</h3>
            <span className={mcpCss.hintCls}>{tx('resources:mcp.auto-save')}</span>
          </div>
          <p className={mcpCss.hintCls}>{tx('resources:mcp.availability-help')}</p>
        </div>}
        {(!serverPage || scope === 'workspace') && <p className="m-0 text-xs text-muted-foreground">
          {scopeLabel(definitionOwner)} · {inheritance ? tx('resources:source-policy.inherits') : authored
            ? tx('resources:source-policy.authored', { p0: scopeLabel(scope) }) : tx('resources:source-policy.unset')}
        </p>}
        <UnitReset.Provider value={unit.resets}>
          <SourcePolicyFields serverPage={serverPage} resetAction={serverPage ? reset : undefined} name={id} agent={agent} value={unit.draft ? unit.displayed : authored ?? effective}
            change={unit.apply} disabled={blocked} tools={tools} catalog={catalog} />
        </UnitReset.Provider>
        {application.state !== 'unavailable' && <p role="status" className="m-0 text-xs text-muted-foreground">
          {tx('settings:copy.capabilities')} · {observedResultLabel(tx, application)}
          {('diagnostic' in application) && ` · ${application.diagnostic}`}
        </p>}
        {!serverPage && reset && <div>{reset}</div>}
      </section>
  );
  const feedback = <>
    {saving && <p role="status" className="m-0 text-xs text-muted-foreground">{tx('settings:catalog.saving')}</p>}
    <FailedIntentRecovery unit={unit} />
    <UnitOutcomeNotice title={id} outcome={unit.outcome} />
  </>;
  if (!quick) return <>{fields}{feedback}</>;
  return <div className="flex min-w-0 flex-wrap items-center justify-end gap-1.5" aria-busy={saving}>
    <Switch aria-label={tx('settings:catalog.enable', { name: id })} checked={enabled}
      disabled={blocked || saving || (!enabled && quick.valid === false)}
      onCheckedChange={checked => {
        if (policy.exposure !== 'disabled') lastExposure.current = policy.exposure;
        unit.apply({ ...policy, exposure: checked ? lastExposure.current : 'disabled' });
      }} />
    {quick.open ? <Modal open title={id} closeLabel={tx('workflows:dialog.close')} onClose={quick.close}>
      {fields}{feedback}
    </Modal> : feedback}
  </div>;
}
