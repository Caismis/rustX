import { useEffect, useState, type ReactNode } from 'react';
import type { SourceScope, SourceSettings, WorkflowToolSource } from '../../../../../protocol/app-server/v88';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Tabs, TabsList, TabsPanel, TabsTab } from '@/components/ui/tabs';
import { CatalogSearch } from '../../../presentation/catalog/CatalogControls';
import { documentAuthoring } from '../../settings/projection';
import type { LoadMcpTools, McpFocus } from '../types';
import { McpPermissionDetail } from '../shared/McpPermissionDetail';
import { McpEditor } from './McpEditor';
import { McpToolCard } from './McpToolCard';
import { mcpCss } from './mcpCss';

type Section = 'tools' | 'permissions' | 'connection';

interface Props {
  source: SourceSettings;
  scope: SourceScope;
  revision?: string;
  focus: McpFocus & { name: string };
  scopeControl: ReactNode;
  onClose: () => void;
  loadMcpTools: LoadMcpTools;
  listingAuthority: string;
  listingAvailable: boolean;
}

function useToolListing({ enabled, name, scope, authority, load }: {
  enabled: boolean; name: string; scope: SourceScope; authority: string; load: LoadMcpTools;
}) {
  const [attempt, setAttempt] = useState(0);
  const requestKey = JSON.stringify([name, scope, authority, attempt]);
  const [listing, setListing] = useState<{ key: string; result?: WorkflowToolSource }>();
  const current = listing?.key === requestKey ? listing : undefined;
  useEffect(() => {
    if (!enabled || current) return;
    const controller = new AbortController();
    void load(scope, name, scope, controller.signal).then(result => {
      if (!controller.signal.aborted) setListing({ key: requestKey, result: result?.kind === 'mcp' && result.scope === scope && result.source_id === name ? result : undefined });
    }, () => {
      if (!controller.signal.aborted) setListing({ key: requestKey });
    });
    return () => controller.abort();
  }, [enabled, current, load, name, requestKey, scope]);
  return { current: enabled ? current : undefined, refresh: () => setAttempt(value => value + 1) };
}

export function McpServerDetail({ source, scope, revision, focus, scopeControl, onClose, loadMcpTools, listingAuthority, listingAvailable }: Props) {
  const tx = useTranslation();
  const initialSection = focus.mode === 'permissions' ? 'permissions' : focus.mode === 'connection' ? 'connection' : 'tools';
  const [section, setSection] = useState<Section>(initialSection);
  const [openedConnection, setOpenedConnection] = useState(initialSection === 'connection');
  const [openedListing, setOpenedListing] = useState(initialSection !== 'connection');
  const [query, setQuery] = useState('');
  const { current, refresh } = useToolListing({
    enabled: listingAvailable && openedListing, name: focus.name, scope, authority: listingAuthority, load: loadMcpTools,
  });
  const tools = current?.result?.state === 'listed' ? current.result.tools : undefined;
  const mcp = documentAuthoring(scope === 'user' ? source.user_mcp : source.workspace_mcp);
  const authored = mcp.state === 'structured' && Object.hasOwn(mcp.document, focus.name) ? mcp.document[focus.name] : undefined;
  const normalized = query.trim().toLocaleLowerCase();
  const filtered = tools?.filter(tool => !normalized || [tool.name, tool.description].some(value => value?.toLocaleLowerCase().includes(normalized)));
  const loading = listingAvailable && openedListing && !current;

  return (
    <Tabs value={section} onValueChange={key => {
      const next = key as Section;
      if (next === 'connection') setOpenedConnection(true);
      else setOpenedListing(true);
      setSection(next);
    }}>
      {/* Automatic activation matches the pre-refactor react-aria Tabs behavior: arrow keys move focus and activate the tab at once. */}
      <TabsList activateOnFocus aria-label={tx('resources:mcp.detail-tabs')}>
        <TabsTab nativeButton={false} render={<div />} value="tools">{tx('resources:mcp.tools')}</TabsTab>
        <TabsTab nativeButton={false} render={<div />} value="permissions">{tx('resources:mcp.permissions')}</TabsTab>
        <TabsTab nativeButton={false} render={<div />} value="connection">{tx('settings:mcp.connection')}</TabsTab>
      </TabsList>
      <TabsPanel value="tools" className={mcpCss.serverPanel}>
        <div className={mcpCss.sectionHead}>
          <h4 className={mcpCss.sectionTitle}>{tools ? tx('resources:mcp.tools-count', { count: tools.length }) : tx('resources:mcp.tools')}</h4>
          {tools && <div className={mcpCss.toolToolbar}>
            {tools.length > 0 && <CatalogSearch label={tx('resources:mcp.find-tools')} value={query} onChange={setQuery} />}
            <Button size="coss-sm" variant="outline" onClick={refresh}>{tx('resources:refresh')}</Button>
          </div>}
        </div>
        {loading ? <p role="status" className={mcpCss.hintCls}>{tx('resources:mcp.tools-loading')}</p>
          : !tools ? <div className={mcpCss.toolFeedback}>
            <p role="status" className={mcpCss.hintCls}>{tx('resources:mcp.tools-failed')}</p>
            <Button size="coss-sm" variant="outline" onClick={refresh}>{tx('resources:mcp.tools-retry')}</Button>
          </div>
          : tools.length === 0 ? <p role="status" className={mcpCss.hintCls}>{tx('resources:mcp.tools-empty')}</p>
          : filtered?.length === 0 ? <p role="status" className={mcpCss.hintCls}>{tx('resources:mcp.tools-no-match')}</p>
          : authored && mcp.state === 'structured' && <ul className={mcpCss.toolCards} role="list">
            {filtered?.map(tool => <McpToolCard key={tool.name} tool={tool} server={focus.name} authored={authored} revision={mcp.revision} />)}
          </ul>}
      </TabsPanel>
      <TabsPanel value="permissions" className={mcpCss.serverPanel} keepMounted>
        <McpPermissionDetail embedded={openedConnection} source={source} scope={scope} revision={revision} name={focus.name} tools={tools} />
      </TabsPanel>
      {openedConnection && <TabsPanel value="connection" className={mcpCss.serverPanel} keepMounted>
        <McpEditor key={`${scope}:${focus.name}`} source={source} scope={scope} focus={focus} scopeControl={scopeControl} close={onClose} />
      </TabsPanel>}
    </Tabs>
  );
}
