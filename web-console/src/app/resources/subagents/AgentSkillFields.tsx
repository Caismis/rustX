import { useId } from 'react';
import type { SourceScope, SourceSettings, AgentSkillSelection } from '../../../../../protocol/app-server/v89';
import type { AppServerClient } from '../../../client/app-server';
import { useTranslation } from '../../../locale/react';
import { Switch } from '@/components/ui/switch';
import { useSkillCatalog } from '../skills/useSkillCatalog';
import { ResourceChoices, ScopedChoices, resourceScopes } from './ScopedChoices';
import { subagentsCss } from './subagentsCss';

export function AgentSkillFields({ client, source, scope, active, executionSession, value, change }: {
  client?: AppServerClient; source: SourceSettings; scope: SourceScope; active: boolean; executionSession?: string;
  value: AgentSkillSelection; change: (next: AgentSkillSelection) => void;
}) {
  const tx = useTranslation();
  const heading = useId();
  const catalog = useSkillCatalog(client, source, active, scope, 0, executionSession);
  const scopes = resourceScopes(scope);
  const skills = (catalog?.skills ?? []).filter(skill => !skill.disable_model_invocation && scopes.includes(skill.provenance.source));
  const selected = value === 'all' ? skills.filter(skill => skill.enabled_by_default).map(skill => skill.catalog.name) : value;
  const names = new Set(skills.map(skill => skill.catalog.name));
  const unavailable = catalog && !catalog.error ? selected.filter(name => !names.has(name)) : [];
  return <div className={subagentsCss.choiceGroup} role="group" aria-labelledby={heading}>
    <div className={subagentsCss.sectionHead}>
      <h3 id={heading} className={subagentsCss.sectionSubtitle}>{tx('settings:extension-detail.skill-prompt-visibility')}</h3>
      <div className={subagentsCss.toolSwitch}>
        <span>{tx('resources:subagents.all-skills')}</span>
        <Switch aria-label={tx('resources:subagents.all-skills')} checked={value === 'all'}
          onCheckedChange={checked => change(checked ? 'all' : [])} />
      </div>
    </div>
    {catalog?.error ? <p role="status" className={subagentsCss.panelHint}>{tx('resources:subagents.skills-failed')}</p>
      : !catalog && client && active ? <p role="status" className={subagentsCss.panelHint}>{tx('resources:subagents.discovering-skills')}</p>
      : scopes.map(owner => {
        const options = skills.filter(skill => skill.provenance.source === owner).map(skill => skill.catalog);
        return <ScopedChoices key={owner} owner={owner}>
          {options.length ? <ResourceChoices label={tx(owner === 'workspace' ? 'resources:scope.workspace' : 'resources:scope.global')}
            options={options} selected={selected} change={change} /> : <p className={subagentsCss.panelHint}>{tx('resources:subagents.no-skills')}</p>}
        </ScopedChoices>;
      })}
    {!!unavailable.length && <div className={subagentsCss.scopedChoices}>
      <span className={subagentsCss.scopeHeading}>{tx('resources:subagents.unavailable-skills')}</span>
      <ResourceChoices label={tx('resources:subagents.unavailable-skills')} options={unavailable.map(name => ({ name }))}
        selected={selected} change={change} />
    </div>}
  </div>;
}
