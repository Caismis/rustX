import { useId, useState, type ReactNode } from 'react';
import { ChevronDownIcon, SearchIcon } from 'lucide-react';
import type { McpIcon, SourceScope } from '../../../../../protocol/app-server/v97';
import { CatalogIcon } from '../../../presentation/catalog/CatalogIcon';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { InputGroup, InputGroupAddon, InputGroupInput } from '@/components/ui/input-group';
import { subagentsCss } from './subagentsCss';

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

type ResourceOption = { name: string; description?: string; icons?: McpIcon[] };

function ToolChoiceRow({ option, checked, onChange, control }: {
  control?: ReactNode;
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
        <span className="flex min-w-0 items-start gap-1.5">
          <CatalogIcon icons={option.icons} size={14} />
          <span className={subagentsCss.toolChoiceName}>{name}</span>
        </span>
        {description && <span id={descriptionId} className={subagentsCss.toolChoiceDescription}>{description}</span>}
      </span>
    </label>
    {description && <Button type="button" variant="ghost" size="icon-xs" className={subagentsCss.toolChoiceDetails} aria-expanded={expanded} aria-controls={descriptionId}
      aria-label={tx('resources:subagents.tool-description', { name })} onClick={() => setExpanded(!expanded)}>
      <ChevronDownIcon className="size-3.5 text-muted-foreground transition-transform" aria-hidden="true" />
    </Button>}
    {control && <div className="col-span-full min-w-0 px-3 pb-2 sm:col-span-1 sm:col-start-3 sm:row-start-1 sm:w-44 sm:p-1">{control}</div>}
  </div>;
}

export function ResourceChoices({ label, options, selected, change, compactTools = false, selectedControl }: {
  selectedControl?: (name: string) => ReactNode;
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
      <InputGroup>
        <InputGroupAddon align="inline-start">
          <SearchIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
        </InputGroupAddon>
        <InputGroupInput size="sm" type="search" aria-label={tx('resources:subagents.filter-choices-for', { p0: label })}
          placeholder={tx('resources:subagents.filter-choices')} value={query} onChange={event => setQuery(event.target.value)}
          onKeyDown={event => { if (event.key === 'Enter') event.preventDefault(); }} />
      </InputGroup>
    </div>}
    {matching.length ? <div className={compactTools ? subagentsCss.toolChoiceList : subagentsCss.resourceChoices}>
      {matching.map(option => compactTools
        ? <ToolChoiceRow control={checked.has(option.name) && selectedControl?.(option.name)} key={option.name} option={option} checked={checked.has(option.name)} onChange={include => update(option.name, include)} />
        : <label key={option.name} className={subagentsCss.resourceChoice} title={option.description}>
          <Checkbox aria-label={option.name} checked={checked.has(option.name)}
            onCheckedChange={checkedNow => update(option.name, checkedNow)} />
          <span className="min-w-0">
            <span className={subagentsCss.choiceName}>{option.name}</span>
            {option.description && <span className={subagentsCss.choiceDescription}>{option.description}</span>}
          </span>
        </label>)}
    </div> : <p className={subagentsCss.noMatches} role="status">{tx('resources:subagents.no-matching-choices')}</p>}
  </div>;
}
