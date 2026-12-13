import { Button } from '@/components/ui/button';
import { useTranslation } from '../../../../../locale/react';
import { CheckboxList } from '../../../../settings/forms/controls';
import { Toggle } from '../../../../settings/primitives/aria';
import { ChildExtensionFields, ChildToolFields } from '../../../../settings/tools/ChildToolFields';
import { EffectiveTools } from '../../../../settings/tools/EffectiveTools';
import { SourcePolicyFields } from '../../../../resources/shared/SourcePolicyFields';
import { sameBlockPath } from '../../../document/model';
import { useNode, type PanelProps } from './shared';

/** Each override replaces one entire dimension. Removing the property restores
 * Profile inheritance. An authored empty selection deliberately grants none. */
export function AgentSettings(props: PanelProps) {
  const tx = useTranslation();
  const { node, at, update } = useNode(props, 'agent');
  const resources = props.vocabulary?.resources;
  const saved = props.vocabulary?.agent_nodes?.find(entry => entry.profile === node.profile && entry.address.node === props.id
    && sameBlockPath(entry.address.block, props.block));
  const sources = new Map(Object.entries(node.tools?.sources ?? {}));
  const ids = new Set([...(resources?.sources ?? []), ...sources.keys()]);
  const skills = resources?.skills ?? [];
  const override = (key: 'tools' | 'skills' | 'plugins') => <Toggle label={tx(`settings:tools-page.override-${key}`)}
    checked={node[key] != null} onChange={enabled => update(current => {
      const next = { ...current };
      if (!enabled) delete next[key];
      else if (key === 'skills') next.skills = [];
      else if (key === 'plugins') next.plugins = {};
      else next.tools = {};
      return next;
    }, at(key))} />;
  return <details className="min-w-0 border-t border-border py-3">
    <summary className="cursor-pointer text-sm font-medium">{tx('resources:subagents.tools')} · {tx('settings:native-extensions.native-extensions')}</summary>
    <div className="grid min-w-0 gap-3 pt-3">
      <p className="m-0 text-xs text-muted-foreground">{tx('settings:tools-page.override-help')}</p>
      {override('tools')}
      {node.tools && <>
        <ChildToolFields resources={resources} value={node.tools} todo={node.plugins?.todo?.enabled}
          change={tools => update(current => ({ ...current, tools }), at('tools'))} />
        {[...ids].map(id => <section key={id} className="grid min-w-0 gap-2">
          <SourcePolicyFields agent={node.profile} name={id} value={sources.get(id)} change={policy => {
            const next = new Map(sources).set(id, policy);
            update(current => ({ ...current, tools: { ...current.tools, sources: Object.fromEntries(next) } }), at('tools', 'sources', { key: id }));
          }} />
          {sources.has(id) && <Button type="button" variant="outline" size="coss-sm" onClick={() => {
            const next = new Map(sources);
            next.delete(id);
            update(current => ({ ...current, tools: { ...current.tools, sources: Object.fromEntries(next) } }), at('tools', 'sources', { key: id }));
          }}>{tx('resources:source-policy.remove')}</Button>}
        </section>)}
      </>}
      {override('skills')}
      {node.skills && <CheckboxList label={tx('settings:extension-detail.skill-prompt-visibility')} values={skills} selected={node.skills}
        change={skills => update(current => ({ ...current, skills }), at('skills'))} />}
      {override('plugins')}
      {node.plugins && <ChildExtensionFields value={node.plugins} change={plugins => update(current => ({ ...current, plugins }), at('plugins'))} />}
      <EffectiveTools context="workflow" workflow={saved} inspection={saved?.inspection} />
    </div>
  </details>;
}
