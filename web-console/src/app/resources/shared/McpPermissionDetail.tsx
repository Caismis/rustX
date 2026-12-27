/* Copyright (c) 2026 DeepSeek. MIT. Adapted resource controls; see PROVENANCE.md. */
import type { McpWrite, ResourcePermissionSet, SourceScope, SourceSettings, WorkflowToolChoice } from '../../../../../protocol/app-server/v105';
import { useTranslation } from '../../../locale/react';
import { UnitForm } from '../../settings/forms/bridge';
import { documentAuthoring } from '../../settings/projection';
import { ConfigUnavailable } from '../../settings/forms/ConfigUnavailable';
import { ResourcePermissionFields, blankResourcePermissions } from '../../settings/forms/ResourcePermissionFields';
import { mcpCss } from '../mcp/mcpCss';
import { McpAccess } from './AvailabilityDetail';
import type { SourceCatalogRead } from './SourcePolicyFields';

function permissionsCleared(permissions: ResourcePermissionSet | null | undefined): boolean {
  if (permissions == null) return true;
  return permissions.plan === 'default'
    && permissions.automatic === 'default'
    && permissions.full_access === 'default';
}

export function McpPermissionDetail({
  source,
  scope,
  name,
  tools,
  catalog,
  embedded = false,
}: {
  source: SourceSettings;
  scope: SourceScope;
  name: string;
  tools?: readonly WorkflowToolChoice[];
  catalog?: SourceCatalogRead;
  embedded?: boolean;
}) {
  const tx = useTranslation();
  const mcp = documentAuthoring(scope === 'user' ? source.user_mcp : source.workspace_mcp);
  const authored = mcp.state === 'structured' && Object.hasOwn(mcp.document, name) ? mcp.document[name] : undefined;
  return (
    <section className={mcpCss.permissionGroups} aria-label={tx('resources:mcp.permissions')}>
      <section className={mcpCss.serverRules} aria-label={tx('resources:mcp.approval-rules')}>
        {mcp.state === 'structured' && authored ? <UnitForm<McpWrite>
          embedded={embedded}
          title={tx('resources:mcp.permissions')}
          legendHidden
          authored={authored} revision={mcp.revision}
          blank={{ definition: { type: 'stdio', command: '', args: [], permissions: blankResourcePermissions }, retained_env: [], retained_headers: [] }}
          removable={false}
          saveLabel={tx('resources:mcp.save-rules')}
          mutation={value => ({ kind: 'mcp', id: name, authored: value })}
        >
          {(value, change) => (
            <div className="grid gap-4">
              <McpAccess value={value.definition} catalog={catalog} tools={tools} change={definition => change({ ...value, definition: { ...value.definition, ...definition } })} />
              <h3 className={mcpCss.permissionTitle}>{tx('resources:mcp.approval-rules')}</h3>
              <div className="divide-y divide-border"><ResourcePermissionFields rows
              value={value.definition.permissions}
              change={permissions => change({
                ...value,
                definition: { ...value.definition, permissions: permissionsCleared(permissions) ? undefined : permissions ?? undefined },
              })}
            /></div></div>
          )}
        </UnitForm> : mcp.state === 'structured' && scope === 'workspace'
          ? <p className={mcpCss.hintCls}>{tx('resources:mcp.approval-rules-inherited')}</p>
          : <ConfigUnavailable />}
      </section>
    </section>
  );
}
