/* Copyright (c) 2026 DeepSeek. MIT. Adapted resource controls; see PROVENANCE.md. */
import type { McpWrite, ResourcePermissionSet, SourceScope, SourceSettings, WorkflowToolChoice } from '../../../../../protocol/app-server/v89';
import { useTranslation } from '../../../locale/react';
import { UnitForm } from '../../settings/forms/bridge';
import { documentAuthoring } from '../../settings/projection';
import { ConfigUnavailable } from '../../settings/forms/ConfigUnavailable';
import { ResourcePermissionFields, blankResourcePermissions } from '../../settings/forms/ResourcePermissionFields';
import { mcpCss } from '../mcp/mcpCss';
import { AvailabilityDetail } from './AvailabilityDetail';
import type { SourceCatalogRead } from './SourcePolicyFields';

function permissionsCleared(permissions: ResourcePermissionSet | null | undefined): boolean {
  if (permissions == null) return true;
  return permissions.plan === 'default'
    && permissions.automatic === 'default'
    && permissions.full_access === 'default';
}

/** Source availability plus three-mode MCP server permission overrides.
 *
 * Server approval rules share the connection editor's MCP transaction (one
 * draft, one document write per page save). Root-Agent tool availability is an
 * independent config unit that autosaves on its own. */
export function McpPermissionDetail({
  source,
  scope,
  revision,
  name,
  tools,
  catalog,
  embedded = false,
}: {
  source: SourceSettings;
  scope: SourceScope;
  revision?: string;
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
        <h4 className="m-0 text-sm font-semibold text-foreground">{tx('resources:mcp.approval-rules')}</h4>
        <p className={mcpCss.hintCls}>{tx('resources:mcp.approval-rules-help')}</p>
        {mcp.state === 'structured' && authored ? <UnitForm<McpWrite>
          embedded={embedded}
          title={tx('resources:mcp.permissions')}
          legendHidden
          authored={authored}
          blank={{ definition: { type: 'stdio', command: '', args: [], permissions: blankResourcePermissions }, retained_env: [], retained_headers: [] }}
          revision={mcp.revision}
          removable={false}
          saveLabel={tx('resources:mcp.save-rules')}
          mutation={value => ({ kind: 'mcp', id: name, authored: value })}
        >
          {(value, change) => (
            <div className={mcpCss.modeFields}><ResourcePermissionFields
              value={value.definition.permissions}
              change={permissions => change({
                ...value,
                definition: { ...value.definition, permissions: permissionsCleared(permissions) ? undefined : permissions ?? undefined },
              })}
            /></div>
          )}
        </UnitForm> : mcp.state === 'structured' && scope === 'workspace'
          ? <p className={mcpCss.hintCls}>{tx('resources:mcp.approval-rules-inherited')}</p>
          : <ConfigUnavailable />}
      </section>
      {revision !== undefined && <div className={mcpCss.serverRules}>
        <h4 className="m-0 text-sm font-semibold text-foreground">{tx('resources:mcp.availability')}</h4>
        <p className={mcpCss.hintCls}>{tx('resources:mcp.availability-help')}</p>
        <AvailabilityDetail source={source} scope={scope} revision={revision} family="mcp" name={name} tools={tools} catalog={catalog} />
      </div>}
    </section>
  );
}
