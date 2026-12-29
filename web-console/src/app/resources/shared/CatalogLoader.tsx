import { useLayoutEffect, useRef, type ReactNode } from 'react';
import type { McpIcon, WorkflowToolSource } from '../../../../../protocol/app-server/v108';
import { Button } from '@/components/ui/button';
import { useTranslation } from '../../../locale/react';
import type { CatalogRead } from '../../../client/tool-catalog';
import { useCatalogRead } from '../../tool-catalog';
import { CatalogIcon } from '../../../presentation/catalog/CatalogIcon';

type ToolOption = { name: string; description?: string; icons?: McpIcon[] };
export type SourceCatalogRead = CatalogRead<WorkflowToolSource>;

export function CatalogLoader({ catalog, tools, children }: {
  catalog?: SourceCatalogRead; tools?: readonly ToolOption[]; children: (options?: readonly ToolOption[]) => ReactNode;
}) {
  const tx = useTranslation();
  const listing = useCatalogRead(catalog);
  const request = useRef<AbortController | null>(null);
  useLayoutEffect(() => () => request.current?.abort(), [catalog]);
  const list = (refresh = false) => {
    request.current?.abort();
    const controller = new AbortController();
    request.current = controller;
    catalog?.load(refresh, controller.signal);
  };
  const listed = listing.status === 'ready' && listing.value.state === 'listed' ? listing.value : undefined;
  const failed = listing.status === 'failed' || listing.status === 'ready' && !listed;
  const listedTools = listed?.tools ?? tools;
  const catalogActions = catalog && <div className="flex min-w-0 flex-wrap items-center gap-2">
    {listed && <CatalogIcon icons={listed.server?.icons} />}
    {listing.status !== 'idle' && <span role="status" className={listed?.tools.length && !failed && listing.status === 'ready' ? 'sr-only' : 'text-xs text-muted-foreground'}>
      {tx(listing.status === 'loading' ? 'resources:source-policy.loading-mcp-tools'
        : failed ? 'resources:source-policy.mcp-tools-failed'
          : listed?.tools.length ? 'resources:source-policy.catalog-listed' : 'resources:source-policy.mcp-empty')}
    </span>}
    <Button type="button" size="sm" variant="outline" disabled={listing.status === 'loading'} onClick={() => list(listing.status !== 'idle')}>
      {tx(failed ? 'resources:source-policy.retry-mcp-tools' : listing.status === 'idle' ? 'resources:plugins.load-tools' : 'resources:refresh')}
    </Button>
  </div>;
  return <>{catalogActions}{children(listedTools)}</>;
}
