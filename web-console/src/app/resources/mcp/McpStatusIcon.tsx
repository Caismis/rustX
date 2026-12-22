import { useTranslation } from '../../../locale/react';
import type { SourceScope } from '../../../../../protocol/app-server/v103';
import { useCatalogRead, useMcpCatalog, type McpCatalog } from '../../tool-catalog';
import { CatalogIcon } from '../../../presentation/catalog/CatalogIcon';
import { Tooltip } from '../../../presentation/primitives/Tooltip';
import { type ExtensionEntry } from '../shared/inventory';
import type { ProbeState } from './useMcpProbes';
import { McpIcon } from './McpIcon';
import { mcpCss } from './mcpCss';

/** Configuration observations never claim a live Agent connection. */
export function McpStatusIcon({ entry, probe, scope, mcpCatalog }: { entry: ExtensionEntry; probe?: ProbeState; scope: SourceScope; mcpCatalog?: McpCatalog }) {
  const tx = useTranslation();
  const listing = useCatalogRead(useMcpCatalog(mcpCatalog, scope, entry.name, entry.owner));
  const state = entry.valid === false ? 'invalid' : probe ?? 'unknown';
  const label = [tx(state === 'unknown' || state === 'invalid' ? `settings:mcp.status-${state}` : `settings:mcp.probe-${state}`), ...entry.diagnostics].filter(Boolean).join('\n');
  return <Tooltip label={label} side="top" maxWidth={256}>
    <span className={mcpCss.icon} role="img" aria-label={label}>
      <CatalogIcon icons={listing.status === 'ready' ? listing.value.server?.icons : undefined} fallback={<McpIcon />} />
      <span className={mcpCss.dot} hidden={state === 'unknown'} data-status={state} aria-hidden="true"/>
    </span>
  </Tooltip>;
}
