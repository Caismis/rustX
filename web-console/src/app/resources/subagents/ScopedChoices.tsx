import { useId, useState, type ReactNode } from 'react';
import type { SourceScope } from '../../../../../protocol/app-server/v86';
import { useTranslation } from '../../../locale/react';
import { IconChevronDownOutline14, IconSearchOutline16 } from '../../../presentation/primitives/icons';
import { subagentsCss } from './subagentsCss';
import { Input as TextInput } from '@/presentation/primitives/Input';
import { Checkbox } from '@/components/ui/checkbox';

export function resourceScopes(scope: SourceScope): readonly SourceScope[] {
  return scope === 'workspace' ? ['workspace', 'user'] : ['user'];
}

export function ScopedChoices({ owner, children }: { owner: SourceScope; children: ReactNode }) {
  const tx = useTranslation();
  const label = tx(owner === 'workspace' ? 'resources:scope.workspace' : 'resources:scope.global');
  return <section aria-label={label} className={subagentsCss.scopedChoices}>
    <span className={subagentsCss.scopeHeading}>{label}</span>
    {children}
  </section>;
}

type ResourceOption = { name: string; description?: string };

function ToolChoiceRow({ option, checked, onChange }: {
  option: ResourceOption; checked: boolean; onChange: (checked: boolean) => void;
}) {
  const tx = useTranslation();
  const descriptionId = useId();
  const [expanded, setExpanded] = useState(false);
  const { name, description } = option;
  return <div className={subagentsCss.toolChoiceRow} data-expanded={expanded || undefined}>
    <label className={subagentsCss.toolChoiceLabel}>
      <Checkbox checked={checked} aria-label={name} onCheckedChange={onChange} />
      <span className={subagentsCss.toolChoiceText}>
        <span className={subagentsCss.toolChoiceName}>{name}</span>
        {description && <span id={descriptionId} className={subagentsCss.toolChoiceDescription}>{description}</span>}
      </span>
    </label>
    {description && <button type="button" className={subagentsCss.toolChoiceDetails} aria-expanded={expanded} aria-controls={descriptionId}
      aria-label={tx('resources:subagents.tool-description', { name })} onClick={() => setExpanded(!expanded)}>
      <IconChevronDownOutline14 />
    </button>}
  </div>;
}

export function ResourceChoices({ label, options, selected, change, compactTools = false }: {
  label: string;
  options: readonly ResourceOption[];
  selected: readonly string[];
  change: (next: string[]) => void;
  compactTools?: boolean;
}) {
  const tx = useTranslation();
  const [query, setQuery] = useState('');
  const searchable = options.length > 12;
  const term = searchable ? query.trim().toLowerCase() : '';
  const matching = term ? options.filter(({ name, description }) =>
    name.toLowerCase().includes(term) || description?.toLowerCase().includes(term)) : options;
  const checked = new Set(selected);
  const update = (name: string, include: boolean) => change(include ? (checked.has(name) ? [...selected] : [...selected, name]) : selected.filter(id => id !== name));
  return <div className={subagentsCss.resourceList} role="group" aria-label={label}>
    {searchable && <div className={subagentsCss.filter}>
      <IconSearchOutline16 />
      <TextInput type="search" aria-label={tx('resources:subagents.filter-choices-for', { p0: label })}
        placeholder={tx('resources:subagents.filter-choices')} value={query} onChange={event => setQuery(event.target.value)}
        onKeyDown={event => { if (event.key === 'Enter') event.preventDefault(); }} />
    </div>}
    {matching.length ? <div className={compactTools ? subagentsCss.toolChoiceList : subagentsCss.resourceChoices}>
      {matching.map(option => compactTools
        ? <ToolChoiceRow key={option.name} option={option} checked={checked.has(option.name)} onChange={include => update(option.name, include)} />
        : <label key={option.name} className={subagentsCss.resourceChoice} title={option.description}>
          <Checkbox aria-label={option.name} checked={checked.has(option.name)}
            onCheckedChange={checkedNow => update(option.name, checkedNow)} />
          <span>
            <span className={subagentsCss.choiceName}>{option.name}</span>
            {option.description && <span className={subagentsCss.choiceDescription}>{option.description}</span>}
          </span>
        </label>)}
    </div> : <p className={subagentsCss.noMatches} role="status">{tx('resources:subagents.no-matching-choices')}</p>}
  </div>;
}
