import type { ToolCatalogPage } from '../../../protocol/app-server/tool-catalog';
import { useMemo, useSyncExternalStore } from 'react';
import type { SourceScope, WorkflowToolSource } from '../../../protocol/app-server/v100';
import type { AppServerClient } from '../client/app-server';
import { idleCatalog, type CatalogRead } from '../client/tool-catalog';
import type { WorkspaceAuthorityObservation } from '../workspaces/authority';
import { sameEndpoint } from '../../shared/workspaces/endpoint';
import { WorkspaceHostError, type ProductHostWorkspaces } from '../../shared/workspaces/host';

export function bindToolCatalog({ client, host, hostAuthority, workspaceId, expectedDirectory, executionSession, clientDirectory }: {
  client: AppServerClient; host: () => ProductHostWorkspaces | undefined; hostAuthority?: WorkspaceAuthorityObservation;
  workspaceId?: string; expectedDirectory?: string; executionSession?: { id: string; cwd: string }; clientDirectory?: string;
}) {
  const { endpoint, authorityRevision, authorityId } = client.getSnapshot();
  const workspace = workspaceId ? hostAuthority?.catalog?.workspaces.find(row => row.id === workspaceId) : undefined;
  const registration = workspaceId && [hostAuthority?.scope.authorityId, workspaceId, workspace?.location, clientDirectory];
  const directory = expectedDirectory ?? workspace?.displayPath;
  const session = executionSession && (!workspaceId || !directory || executionSession.cwd === directory) ? executionSession : undefined;
  const scope = JSON.stringify([endpoint, authorityRevision, registration, directory, session?.id, session?.cwd]);
  const hostCurrent = () => workspaceId !== undefined && !!hostAuthority?.current() && sameEndpoint(hostAuthority.scope.endpoint, endpoint)
    && (hostAuthority.currentWorkspace?.(workspaceId) ?? true);
  const current = () => {
    const live = client.getSnapshot();
    return live.endpoint === endpoint && live.authorityRevision === authorityRevision && live.connection === 'connected'
      && (!workspaceId || hostCurrent());
  };
  const toolCatalog: ToolCatalogPage = async (source, cursor, expected_scope, signal, refresh) => {
    if (workspaceId && !hostCurrent()) throw new WorkspaceHostError('product_host_replaced', 'authority_replaced');
    if (!current()) throw new WorkspaceHostError('server_unavailable', 'native_replaced');
    const generation = client.getSnapshot().generation;
    const owns = () => current() && client.getSnapshot().generation === generation;
    const query = { source, cursor, expected_scope, refresh };
    if (workspaceId && !clientDirectory) {
      const workspaces = host();
      if (!workspaces?.workflowWorkspace || !hostAuthority || !authorityId) throw new Error('Product Host unavailable');
      const result = await workspaces.workflowWorkspace(hostAuthority.scope, authorityId, workspaceId, {
        kind: 'tool_catalog', ...query, expected_directory: directory,
        execution_session: session && { id: session.id, cwd: session.cwd },
      }, signal);
      if (!owns() || result.kind !== 'tool_catalog') throw new Error('Tool catalog authority changed');
      return result.catalog;
    }
    const target = clientDirectory ? { kind: 'workspace' as const, directory: clientDirectory } : { kind: 'user' as const };
    const { catalog } = await client.request({ method: 'tools/catalog', params: { target, ...query, execution_session: session?.id } },
      'workflow_tool_catalog', undefined, owns, signal);
    if (!owns()) throw new Error('Tool catalog authority changed');
    return catalog;
  };
  return { scope: client.toolCatalog.scope(scope, toolCatalog, current), toolCatalog };
}

const subscribeIdle = () => () => {};
const idle = () => idleCatalog;
export function useCatalogRead<T>(read?: CatalogRead<T>) {
  return useSyncExternalStore(read?.subscribe ?? subscribeIdle, read?.getSnapshot ?? idle);
}

export type McpCatalog = (scope: SourceScope, name: string, owner: SourceScope) => CatalogRead<WorkflowToolSource> | undefined;
export function useMcpCatalog(catalog: McpCatalog | undefined, scope: SourceScope, name: string, owner: SourceScope = scope) {
  return useMemo(() => catalog?.(scope, name, owner), [catalog, scope, name, owner]);
}
