/* Copyright (c) 2026 DeepSeek. MIT. Adapted resource controls; see PROVENANCE.md. */
import type { SourcePolicyDocument, SourceSettings, SourceScope, WorkflowToolChoice } from '../../../../../protocol/app-server/v97';
import { CatalogPanel } from '../../../presentation/catalog/CatalogItem';
import { Button } from '@/components/ui/button';
import { useTranslation } from '../../../locale/react';
import { toolSourceId } from '../../settings/capability';
import { UnitOutcomeNotice, UnitReset, useUnitEditing } from '../../settings/forms/bridge';
import { ConfigUnavailable } from '../../settings/forms/ConfigUnavailable';
import { observedResult, observedResultLabel, unitApplication } from '../../settings/projection';
import { useMcpCatalog, type McpCatalog } from '../../tool-catalog';
import { FailedIntentRecovery } from './ResourceAvailability';
import { disabledSourcePolicy, SourcePolicyFields, type SourceCatalogRead } from './SourcePolicyFields';

export function AvailabilityDetail({ source, scope, revision, family, name, tools, catalog, mcpCatalog, definitionOwner = scope }: {
  source: SourceSettings; scope: SourceScope; revision?: string; family: 'mcp' | 'managed_python'; name: string;
  tools?: readonly WorkflowToolChoice[]; catalog?: SourceCatalogRead; mcpCatalog?: McpCatalog; definitionOwner?: SourceScope;
}) {
  const read = useMcpCatalog(mcpCatalog, scope, name, definitionOwner);
  if (revision === undefined) return <ConfigUnavailable />;
  return <RootSourcePolicy source={source} scope={scope} revision={revision} id={toolSourceId(family, name)}
    definitionOwner={definitionOwner} tools={tools} catalog={catalog ?? read} />;
}

function RootSourcePolicy({ source, scope, revision, id, definitionOwner, tools, catalog }: {
  source: SourceSettings; scope: SourceScope; revision: string; id: string; definitionOwner: SourceScope;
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
  return <>
    <CatalogPanel>
      <section className="grid gap-2 min-w-0" aria-label={tx('resources:mcp.availability')} aria-busy={saving}>
        <p className="m-0 text-xs text-muted-foreground">
          {scopeLabel(definitionOwner)} · {inheritance ? tx('resources:source-policy.inherits') : authored
            ? tx('resources:source-policy.authored', { p0: scopeLabel(scope) }) : tx('resources:source-policy.unset')}
        </p>
        <UnitReset.Provider value={unit.resets}>
          <SourcePolicyFields name={id} agent={agent} value={unit.draft ? unit.displayed : authored ?? effective}
            change={unit.apply} disabled={blocked} tools={tools} catalog={catalog} />
        </UnitReset.Provider>
        {application.state !== 'unavailable' && <p role="status" className="m-0 text-xs text-muted-foreground">
          {tx('settings:copy.capabilities')} · {observedResultLabel(tx, application)}
          {('diagnostic' in application) && ` · ${application.diagnostic}`}
        </p>}
        {unit.authoredPresent && <div>
          <Button type="button" variant="outline" size="sm" disabled={blocked} onClick={() => unit.submit(true)}>
            {tx(scope === 'workspace' ? 'resources:source-policy.inherit' : 'resources:source-policy.remove')}
          </Button>
        </div>}
      </section>
    </CatalogPanel>
    {saving && <p role="status" className="m-0 text-xs text-muted-foreground">{tx('settings:catalog.saving')}</p>}
    <FailedIntentRecovery unit={unit} />
    <UnitOutcomeNotice title={id} outcome={unit.outcome} />
  </>;
}
