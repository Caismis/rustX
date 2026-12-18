import { useLayoutEffect, useRef, useState } from 'react';
import type { SourceScope, SourceSettings } from '../../../../../protocol/app-server/v101';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Tabs, TabsList, TabsPanel, TabsTab } from '@/components/ui/tabs';
import { CatalogSearch } from '../../../presentation/catalog/CatalogControls';
import { documentAuthoring } from '../../settings/projection';
import type { McpFocus } from '../types';
import { McpPermissionDetail } from '../shared/McpPermissionDetail';
import { useCatalogRead, useMcpCatalog, type McpCatalog } from '../../tool-catalog';
import { CatalogIcon } from '../../../presentation/catalog/CatalogIcon';
import { McpEditor } from './McpEditor';
import { McpToolCard } from './McpToolCard';
import { mcpCss } from './mcpCss';

type Section = 'tools' | 'permissions' | 'connection';

interface Props {
  source: SourceSettings;
  scope: SourceScope;
  revision?: string;
  focus: McpFocus & { name: string };
  onClose: () => void;
  mcpCatalog: McpCatalog;
  listingAuthority: string;
  listingAvailable: boolean;
}

export function McpServerDetail({ source, scope, revision, focus, onClose, mcpCatalog, listingAuthority, listingAvailable }: Props) {
  const tx = useTranslation();
  const initialSection = focus.mode === 'permissions' ? 'permissions' : focus.mode === 'connection' ? 'connection' : 'tools';
  const [section, setSection] = useState<Section>(initialSection);
  const [openedConnection, setOpenedConnection] = useState(initialSection === 'connection');
  const [modeSlot, setModeSlot] = useState<HTMLDivElement | null>(null);
  const [query, setQuery] = useState('');
  const catalog = useMcpCatalog(listingAvailable ? mcpCatalog : undefined, scope, focus.name);
  const listing = useCatalogRead(catalog);
  const request = useRef<AbortController | null>(null);
  useLayoutEffect(() => () => request.current?.abort(), [catalog]);
  const list = (refresh = false) => {
    request.current?.abort();
    const controller = new AbortController();
    request.current = controller;
    catalog?.load(refresh, controller.signal);
  };
  const result = listing.status === 'ready' ? listing.value : undefined;
  const tools = result?.state === 'listed' ? result.tools : undefined;
  const mcp = documentAuthoring(scope === 'user' ? source.user_mcp : source.workspace_mcp);
  const authored = mcp.state === 'structured' && Object.hasOwn(mcp.document, focus.name) ? mcp.document[focus.name] : undefined;
  const policies = source.resolved?.agent?.tools?.sources ?? (scope === 'user' ? source.user : source.workspace)?.authored?.agent?.tools?.sources;
  const policy = policies && Object.hasOwn(policies, focus.name) ? policies[focus.name] : undefined;
  const configured = new Set([...Object.keys(authored?.definition.tools ?? {}), ...Object.keys(policy?.tool_exposure ?? {}),
    ...(Array.isArray(policy?.selection) ? policy.selection : [])]);
  for (const tool of tools ?? []) configured.delete(tool.name);
  const normalized = query.trim().toLocaleLowerCase();
  const filtered = tools?.filter(tool => !normalized || [tool.name, tool.description].some(value => value?.toLocaleLowerCase().includes(normalized)));
  const loading = listing.status === 'loading';

  return (
    <Tabs value={section} onValueChange={next => {
      if (next === 'connection') setOpenedConnection(true);
      else if (next !== 'tools' && next !== 'permissions') return;
      if (next !== 'tools') request.current?.abort();
      setSection(next);
    }}>
      {/* Automatic activation matches the pre-refactor react-aria Tabs behavior: arrow keys move focus and activate the tab at once. */}
      <div className={mcpCss.editorHeader}>
        <TabsList activateOnFocus aria-label={tx('resources:mcp.detail-tabs')}>
          <TabsTab nativeButton={false} render={<div />} value="tools">{tx('resources:mcp.tools')}</TabsTab>
          <TabsTab nativeButton={false} render={<div />} value="permissions">{tx('resources:mcp.permissions')}</TabsTab>
          <TabsTab nativeButton={false} render={<div />} value="connection">{tx('settings:mcp.connection')}</TabsTab>
        </TabsList>
        <div ref={setModeSlot} hidden={section !== 'connection'} />
      </div>
      <TabsPanel value="tools" className={mcpCss.serverPanel}>
        <div className={mcpCss.sectionHead}>
          <h4 className={`${mcpCss.sectionTitle} flex items-center gap-2`}><CatalogIcon icons={result?.server?.icons} />{tools ? tx('resources:mcp.tools-count', { count: tools.length }) : tx('resources:mcp.tools')}</h4>
          {tools && <div className={mcpCss.toolToolbar}>
            {tools.length > 0 && <CatalogSearch label={tx('resources:mcp.find-tools')} value={query} onChange={setQuery} />}
            <Button size="sm" variant="outline" onClick={() => list(true)}>{tx('resources:refresh')}</Button>
          </div>}
        </div>
        {loading ? <p role="status" className={mcpCss.hintCls}>{tx('resources:mcp.tools-loading')}</p>
          : !tools ? <div className={mcpCss.toolFeedback}>
            {listing.status !== 'idle' && <p role="status" className={mcpCss.hintCls}>{tx('resources:mcp.tools-failed')}</p>}
            <Button size="sm" variant="outline" disabled={!catalog} onClick={() => list(listing.status !== 'idle')}>
              {tx(listing.status === 'idle' ? 'resources:plugins.load-tools' : 'resources:mcp.tools-retry')}
            </Button>
          </div>
          : tools.length === 0 ? <p role="status" className={mcpCss.hintCls}>{tx('resources:mcp.tools-empty')}</p>
          : filtered?.length === 0 ? <p role="status" className={mcpCss.hintCls}>{tx('resources:mcp.tools-no-match')}</p>
          : authored && mcp.state === 'structured' && <ul className={mcpCss.toolCards} role="list">
            {filtered?.map(tool => <McpToolCard key={tool.name} tool={tool} server={focus.name} authored={authored} revision={mcp.revision} />)}
          </ul>}
        {!!configured.size && authored && mcp.state === 'structured' && <ul className={mcpCss.toolCards} role="list">
          {[...configured].filter(name => name.toLocaleLowerCase().includes(normalized)).map(name => <McpToolCard key={name}
            tool={{ name, description: tools ? tx('resources:mcp.tool-not-listed') : tx('settings:route.pending') }}
            server={focus.name} authored={authored} revision={mcp.revision} />)}
        </ul>}
      </TabsPanel>
      <TabsPanel value="permissions" className={mcpCss.serverPanel} keepMounted>
        <McpPermissionDetail key={listingAuthority} embedded={openedConnection} source={source} scope={scope} revision={revision} name={focus.name} tools={tools}
          catalog={catalog} />
      </TabsPanel>
      {openedConnection && <TabsPanel value="connection" className={mcpCss.serverPanel} keepMounted>
        <McpEditor key={`${scope}:${focus.name}`} source={source} scope={scope} focus={focus} modeSlot={modeSlot} active={section === 'connection'} close={onClose} />
      </TabsPanel>}
    </Tabs>
  );
}
