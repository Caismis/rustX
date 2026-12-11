import type { LoadMcpTools } from '../types';
import { useId, useLayoutEffect, useState } from 'react';
import type { NamedAgentProfileDocument, SourceScope, SourceSettings, SourceToolSelection, WorkflowToolChoice } from '../../../../../protocol/app-server/v88';
import { useTranslation } from '../../../locale/react';
import { mcpConnectionIdentity } from '../../../bindings/mcp';
import { Button } from '@/components/ui/button';
import { Switch } from '@/components/ui/switch';
import { CheckboxList, Selection, nativeTools } from '../../settings/forms/controls';
import { McpIcon } from '../mcp/McpIcon';
import { ResourceChoices, ScopedChoices, resourceScopes } from './ScopedChoices';
import { subagentsCss } from './subagentsCss';

type Tools = NonNullable<NamedAgentProfileDocument['tools']>;
type Grants = Pick<NamedAgentProfileDocument, 'tools'>;

export function AgentToolFields({ source, scope, value, change, loadMcpTools }: {
  source: SourceSettings; scope: SourceScope; value: Grants; change: (grants: Partial<Grants>) => void;
  loadMcpTools?: LoadMcpTools;
}) {
  const tx = useTranslation();
  const heading = useId();
  const tools = value.tools ?? {};
  const sourceSelections = new Map(Object.entries(tools.sources ?? {}));
  const scopes = resourceScopes(scope);
  const entries = source.prospective_resources?.definitions.filter(entry => entry.valid && scopes.includes(entry.location.scope)) ?? [];
  const mcp = entries.filter(entry => entry.family === 'mcp');
  const inherited = scope === 'user' && source.target.kind === 'workspace';

  return <section className={subagentsCss.section} aria-labelledby={heading}>
    <div className={subagentsCss.sectionHead}>
      <h2 id={heading} className={subagentsCss.sectionTitle}>{tx('resources:subagents.tools')}</h2>
      {!!(tools.builtin?.length || sourceSelections.size) && <Button size="coss-sm" variant="outline"
        onClick={() => change({ tools: { builtin: [], sources: {} } })}>{tx('resources:subagents.clear-tools')}</Button>}
    </div>
    <p className={subagentsCss.panelHint}>{tx('resources:subagents.tools-help')}</p>
    <div className={subagentsCss.nativeTools}>
      <CheckboxList label={tx('settings:extension-detail.native-tools')} values={nativeTools}
        selected={tools.builtin ?? []} change={builtin => change({ tools: { ...tools, builtin } })} />
    </div>
    <fieldset className={subagentsCss.choiceGroup}>
      <legend className={subagentsCss.choiceLegend}>{tx('resources:subagents.mcp-tools')}</legend>
      {scopes.map(owner => {
        // An inherited profile still belongs to Global, even if the current
        // Workspace shadows one of its MCP server definitions.
        const servers = inherited ? Object.keys(source.user_mcp.authored ?? {})
          : mcp.filter(entry => entry.location.scope === owner).map(entry => entry.name);
        const mcpDocument = owner === 'workspace' ? source.workspace_mcp : source.user_mcp;
        return <ScopedChoices key={owner} owner={owner}>
          {servers.length ? <div className={subagentsCss.serverList}>
            {servers.map(name => {
              const authored = mcpDocument?.authored && Object.hasOwn(mcpDocument.authored, name)
                ? mcpDocument.authored[name] : undefined;
              const identity = mcpConnectionIdentity(authored, mcpDocument?.revision) ?? mcpDocument?.revision;
              return <McpServerTools key={JSON.stringify([scope, owner, name, identity])}
                scope={scope} owner={owner} name={name} selected={sourceSelections.get(name)} loadMcpTools={loadMcpTools}
                change={next => {
                  const sources = new Map(sourceSelections);
                  if (next === undefined) sources.delete(name);
                  else sources.set(name, next);
                  change({ tools: { ...tools, sources: Object.fromEntries(sources) } });
                }} />;
            })}
          </div> : <p className={subagentsCss.panelHint}>{tx('resources:subagents.no-mcp-tools')}</p>}
        </ScopedChoices>;
      })}
    </fieldset>
  </section>;
}

function McpServerTools({ scope, owner, name, selected, change, loadMcpTools }: {
  scope: SourceScope; owner: SourceScope; name: string; selected?: SourceToolSelection;
  change: (value: SourceToolSelection | undefined) => void; loadMcpTools?: LoadMcpTools;
}) {
  const tx = useTranslation();
  const [attempt, setAttempt] = useState(0);
  const [result, setResult] = useState<{ attempt: number; tools?: WorkflowToolChoice[] }>();
  const current = result?.attempt === attempt ? result : undefined;
  const discovered = current?.tools;
  const failed = current !== undefined && !discovered;
  useLayoutEffect(() => {
    if (!loadMcpTools || attempt === 0 || current) return;
    const controller = new AbortController();
    const { signal } = controller;
    void loadMcpTools(scope, name, owner, signal).then(
      listed => {
        if (signal.aborted) return;
        const tools = listed?.kind === 'mcp' && listed.scope === owner && listed.state === 'listed' ? listed.tools : undefined;
        setResult({ attempt, tools });
      },
      () => { if (!signal.aborted) setResult({ attempt }); },
    );
    return () => controller.abort();
  }, [attempt, current, loadMcpTools, name, owner, scope]);
  const all = selected === 'all';
  const exact = all ? (discovered ?? []).map(tool => tool.name) : selected ?? [];
  const options = new Map<string, { name: string; description?: string }>(discovered?.map(tool => [tool.name, tool]));
  for (const tool of exact) if (!options.has(tool)) options.set(tool, { name: tool });

  return <section className={subagentsCss.toolServer} aria-label={name}>
    <div className={subagentsCss.toolServerHead}>
      <div className={subagentsCss.toolServerIdentity}>
        <span className={subagentsCss.toolServerIcon} aria-hidden="true"><McpIcon /></span>
        <div className="min-w-0">
          <h3 className={subagentsCss.toolServerName}>{name}</h3>
          {all ? <p className={subagentsCss.toolServerMeta}>{tx('resources:subagents.mcp-includes-new-tools')}</p>
            : options.size > 0 && <p className={subagentsCss.toolServerMeta}>{tx('resources:subagents.mcp-selected-count', { selected: exact.length, total: options.size })}</p>}
        </div>
      </div>
      <div className={subagentsCss.toolSwitch}>
        <span>{tx('resources:subagents.all-mcp-tools')}</span>
        <Switch aria-label={tx('resources:subagents.all-mcp-tools-for', { p0: name })} checked={all}
          onCheckedChange={checked => change(checked ? 'all' : undefined)} />
      </div>
    </div>
    {options.size > 0 && <ResourceChoices compactTools label={tx('resources:subagents.mcp-tool-list', { p0: name })}
      options={[...options.values()]} selected={exact} change={checked => change(checked.length ? checked : undefined)} />}
    {failed ? <div className={subagentsCss.toolStatus}>
      <p role="status" className="m-0">{tx('resources:subagents.mcp-tools-failed')}</p>
      <Button size="coss-sm" variant="outline" disabled={!loadMcpTools} aria-label={tx('resources:subagents.retry-mcp-tools-for', { p0: name })}
        onClick={() => setAttempt(value => value + 1)}>{tx('resources:subagents.retry-mcp-tools')}</Button>
    </div> : attempt === 0 && loadMcpTools ? <div className={subagentsCss.toolStatus}>
      <Button type="button" size="coss-sm" variant="outline" aria-label={tx('resources:subagents.load-mcp-tools-for', { p0: name })}
        onClick={() => setAttempt(1)}>{tx('resources:plugins.load-tools')}</Button>
    </div> : !current && loadMcpTools ? <div className={subagentsCss.toolStatus}><p role="status" className="m-0">{tx('resources:subagents.loading-mcp-tools')}</p></div>
      : discovered?.length === 0 && <div className={subagentsCss.toolStatus}><p className="m-0">{tx('resources:subagents.mcp-empty')}</p></div>}
  </section>;
}

/** Already authored Managed Python selections still use their native source
 * semantics. Keep this independent of the MCP catalog. */
export function ManagedToolSelections({ tools, change }: { tools?: Tools | null; change: (tools: Tools) => void }) {
  const tx = useTranslation();
  const sources = Object.entries(tools?.sources ?? {}).filter(([id]) => id.startsWith('python:'));
  return sources.map(([id, selection]) => <div key={id} className="flex flex-col gap-2">
    <Selection label={id} value={selection} change={next => change({ ...tools, sources: { ...tools?.sources, [id]: next } })} />
    <div>
      <Button type="button" size="coss-sm" variant="outline" onClick={() => {
        const next = { ...tools?.sources };
        delete next[id];
        change({ ...tools, sources: next });
      }}>{tx('settings:extension-detail.remove-source-selection')} {id}</Button>
    </div>
  </div>);
}
