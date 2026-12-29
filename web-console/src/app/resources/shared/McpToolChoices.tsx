import { useId, useState } from 'react';
import { ChevronDownIcon, SearchIcon } from 'lucide-react';
import type { McpIcon } from '../../../../../protocol/app-server/v108';
import { CatalogIcon } from '../../../presentation/catalog/CatalogIcon';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { InputGroup, InputGroupAddon, InputGroupInput } from '@/components/ui/input-group';

const choicesCss = {
  resourceList: 'min-w-0 border-t border-border/70',
  toolChoiceList: 'grid min-w-0 max-h-[300px] overflow-auto overscroll-contain has-[[data-expanded]]:max-h-none divide-y divide-border/70',
  toolChoiceRow: 'group/tool-row grid grid-cols-[minmax(0,1fr)_auto] items-start min-w-0 transition-colors hover:bg-accent/50',
  toolChoiceLabel: 'grid grid-cols-[auto_minmax(0,1fr)] items-start gap-2.5 min-w-0 min-h-8.5 px-3 py-2 cursor-pointer',
  toolChoiceText: 'grid gap-0.5 min-w-0',
  toolChoiceName: 'text-foreground font-mono text-xs font-medium leading-4.5 wrap-anywhere',
  toolChoiceDescription: 'truncate group-data-expanded/tool-row:whitespace-pre-wrap group-data-expanded/tool-row:wrap-anywhere text-xs leading-4.5 text-muted-foreground',
  toolChoiceDetails: 'mt-1.5 mr-1.5 aria-expanded:[&_svg]:rotate-180',
  filter: 'max-w-[260px] m-2',
  noMatches: 'p-2.5 m-0 text-xs text-muted-foreground',
};


type ResourceOption = { name: string; description?: string; icons?: McpIcon[] };

function ToolChoiceRow({ option, checked, onChange }: {
  option: ResourceOption; checked: boolean; onChange: (checked: boolean) => void;
}) {
  const tx = useTranslation();
  const descriptionId = useId();
  const [expanded, setExpanded] = useState(false);
  const { name, description } = option;
  return <div className={choicesCss.toolChoiceRow} data-expanded={expanded || undefined}>
    <label className={choicesCss.toolChoiceLabel}>
      <Checkbox checked={checked} aria-label={name} onCheckedChange={onChange} />
      <span className={choicesCss.toolChoiceText}>
        <span className="flex min-w-0 items-start gap-1.5">
          <CatalogIcon icons={option.icons} size={14} />
          <span className={choicesCss.toolChoiceName}>{name}</span>
        </span>
        {description && <span id={descriptionId} className={choicesCss.toolChoiceDescription}>{description}</span>}
      </span>
    </label>
    {description && <Button type="button" variant="ghost" size="icon-xs" className={choicesCss.toolChoiceDetails} aria-expanded={expanded} aria-controls={descriptionId}
      aria-label={tx('resources:source-policy.tool-description', { name })} onClick={() => setExpanded(!expanded)}>
      <ChevronDownIcon className="size-3.5 text-muted-foreground transition-transform" aria-hidden="true" />
    </Button>}
  </div>;
}

export function McpToolChoices({ label, options, selected, change }: {
  label: string;
  options: readonly ResourceOption[];
  selected: readonly string[];
  change: (next: string[]) => void;
}) {
  const tx = useTranslation();
  const [query, setQuery] = useState('');
  const searchable = options.length > 12;
  const term = searchable ? query.trim().toLowerCase() : '';
  const matching = term ? options.filter(({ name, description }) =>
    name.toLowerCase().includes(term) || description?.toLowerCase().includes(term)) : options;
  const checked = new Set(selected);
  const update = (name: string, include: boolean) => change(include ? (checked.has(name) ? [...selected] : [...selected, name]) : selected.filter(id => id !== name));
  return <div className={choicesCss.resourceList} role="group" aria-label={label}>
    {searchable && <div className={choicesCss.filter}>
      <InputGroup>
        <InputGroupAddon align="inline-start">
          <SearchIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
        </InputGroupAddon>
        <InputGroupInput size="sm" type="search" aria-label={tx('resources:source-policy.filter-choices-for', { p0: label })}
          placeholder={tx('resources:source-policy.filter-choices')} value={query} onChange={event => setQuery(event.target.value)}
          onKeyDown={event => { if (event.key === 'Enter') event.preventDefault(); }} />
      </InputGroup>
    </div>}
    {matching.length ? <div className={choicesCss.toolChoiceList}>
      {matching.map(option => <ToolChoiceRow key={option.name} option={option}
        checked={checked.has(option.name)} onChange={include => update(option.name, include)} />)}
    </div> : <p className={choicesCss.noMatches} role="status">{tx('resources:source-policy.no-matching-choices')}</p>}
  </div>;
}
