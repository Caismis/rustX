import { useId } from 'react';
import type { NamedAgentProfileDocument, SourcePolicyDocument, SourceScope, SourceSettings } from '../../../../../protocol/app-server/v91';
import { useTranslation } from '../../../locale/react';
import { mcpConnectionIdentity } from '../../../bindings/mcp';
import { Button } from '@/components/ui/button';
import { ChildToolFields } from '../../settings/tools/ChildToolFields';
import { EffectiveTools } from '../../settings/tools/EffectiveTools';
import { McpIcon } from '../mcp/McpIcon';
import { extensionEntries } from '../shared/inventory';
import { SourcePolicyFields } from '../shared/SourcePolicyFields';
import { useCatalogRead, useMcpCatalog, type McpCatalog } from '../../tool-catalog';
import { CatalogIcon } from '../../../presentation/catalog/CatalogIcon';
import { ScopedChoices, resourceScopes } from './ScopedChoices';
import { subagentsCss } from './subagentsCss';

type Grants = Pick<NamedAgentProfileDocument, 'tools' | 'plugins'>;

export function AgentToolFields({ source, scope, agent, savedProfile, value, change, mcpCatalog, listingAuthority, openPermissions }: {
  source: SourceSettings; scope: SourceScope; agent: string; savedProfile?: string; value: Grants; change: (grants: Partial<Grants>) => void;
  mcpCatalog?: McpCatalog; listingAuthority?: string;
  openPermissions?: (name: string, owner: SourceScope) => void;
}) {
  const tx = useTranslation();
  const heading = useId();
  const tools = value.tools ?? {};
  const policies = new Map(Object.entries(tools.sources ?? {}));
  const scopes = resourceScopes(scope);
  const workspaceEntries = scope === 'workspace' ? extensionEntries(source, 'workspace', 'mcp', 'owned') : [];
  const workspaceNames = new Set(workspaceEntries.map(entry => entry.name));
  const userEntries = extensionEntries(source, 'user', 'mcp', 'owned').filter(entry => !workspaceNames.has(entry.name));
  const resources = source.prospective_resources;
  const missing = new Set([...policies.keys(), ...Object.keys(resources?.sources ?? {})]);
  for (const entry of [...workspaceEntries, ...userEntries]) missing.delete(entry.name);
  const changeSource = (name: string, policy: SourcePolicyDocument | undefined) => {
    const sources = new Map(policies);
    if (policy === undefined) sources.delete(name);
    else sources.set(name, policy);
    change({ tools: { ...tools, sources: Object.fromEntries(sources) } });
  };

  return <section className={subagentsCss.section} aria-labelledby={heading}>
    <div className={subagentsCss.sectionHead}>
      <h2 id={heading} className={subagentsCss.sectionTitle}>{tx('resources:subagents.tools')}</h2>
    </div>
    <p className={subagentsCss.panelHint}>{tx('resources:subagents.tools-help')}</p>
    <p className={subagentsCss.panelHint}>{tx('resources:source-policy.new-agents')}</p>
    <ChildToolFields value={tools} profile={savedProfile} resources={resources && {
      main: resources.main?.tool_selection,
      agents: Object.fromEntries(Object.entries(resources.agents).map(([name, agent]) => [name, agent.tool_selection])),
    }} todo={value.plugins?.todo?.enabled}
      change={tools => change({ tools })} />
    <fieldset className={subagentsCss.choiceGroup}>
      <legend className={subagentsCss.choiceLegend}>{tx('resources:subagents.mcp-tools')}</legend>
      {scopes.map(owner => {
        const entries = owner === 'workspace' ? workspaceEntries : userEntries;
        const document = owner === 'workspace' ? source.workspace_mcp : source.user_mcp;
        return <ScopedChoices key={owner} owner={owner}>
          {entries.length ? <div className={subagentsCss.serverList}>
            {entries.map(({ name, valid }) => {
              const authored = document?.authored && Object.hasOwn(document.authored, name) ? document.authored[name] : undefined;
              const identity = mcpConnectionIdentity(authored, document?.revision) ?? document?.revision;
              return <AgentSourcePolicy key={JSON.stringify([scope, owner, name, identity, listingAuthority])}
                agent={agent} name={name} policy={policies.get(name)} change={policy => changeSource(name, policy)}
                scope={scope} owner={owner} openPermissions={openPermissions && (() => openPermissions(name, owner))} mcpCatalog={valid === false ? undefined : mcpCatalog} />;
            })}
          </div> : <p className={subagentsCss.panelHint}>{tx('resources:subagents.no-mcp-tools')}</p>}
        </ScopedChoices>;
      })}
      {[...missing].map(name => <AgentSourcePolicy key={name} agent={agent} name={name}
        policy={policies.get(name)} change={policy => changeSource(name, policy)} />)}
    </fieldset>
    {savedProfile && <EffectiveTools inspection={resources?.agents[savedProfile]} mode={source.prospective_approval_mode} />}
  </section>;
}

function AgentSourcePolicy({ agent, name, policy, change, scope = 'user', owner = scope, mcpCatalog, openPermissions }: {
  agent: string; name: string; policy?: SourcePolicyDocument; change: (policy: SourcePolicyDocument | undefined) => void;
  scope?: SourceScope; owner?: SourceScope; mcpCatalog?: McpCatalog; openPermissions?: () => void;
}) {
  const tx = useTranslation();
  const catalog = useMcpCatalog(mcpCatalog, scope, name, owner);
  const listing = useCatalogRead(catalog);
  return <section className={subagentsCss.toolServer} aria-label={name}>
    <div className={subagentsCss.toolServerIdentity}>
      <span className={subagentsCss.toolServerIcon} aria-hidden="true"><CatalogIcon icons={listing.status === 'ready' ? listing.value.server?.icons : undefined} fallback={<McpIcon />} /></span>
      <h3 className={subagentsCss.toolServerName}>{name}</h3>
      {openPermissions && <Button type="button" variant="outline" size="coss-sm" onClick={openPermissions}>{tx('resources:mcp.permissions')}</Button>}
    </div>
    <SourcePolicyFields name={name} agent={agent} value={policy} change={change} catalog={catalog} />
    {policy && <div><Button type="button" size="coss-sm" variant="outline" onClick={() => change(undefined)}>
      {tx('resources:source-policy.remove')}
    </Button></div>}
  </section>;
}
