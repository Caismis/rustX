import { ChevronDownIcon } from 'lucide-react';
import type { NamedAgentProfileDocument } from '../../../../../protocol/app-server/v105';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { Collapsible, CollapsiblePanel, CollapsibleTrigger } from '@/components/ui/collapsible';
import { Switch } from '@/components/ui/switch';
import { useTranslation } from '../../../locale/react';

type Capabilities = NamedAgentProfileDocument['capabilities'];
type Capability = NonNullable<Capabilities>[number];

export function CapabilitySummary({ value }: { value: Capabilities }) {
  const tx = useTranslation();
  if (!value) return tx('resources:subagents.inherited');
  if (!value.length) return tx('resources:subagents.no-tools');
  if (value.length === 1 && value[0] === 'read') return tx('resources:subagents.read-only');
  return value.filter(id => id !== 'read' || !value.includes('edit')).map(id => tx(`resources:subagents.capability.${id}`)).join(' · ');
}

export function CapabilityEditor({ value, change, disabled }: {
  value: Capabilities; change: (next: Capabilities) => void; disabled: boolean;
}) {
  const tx = useTranslation();
  const option = (id: Capability) => {
    const included = id === 'read' && value?.includes('edit');
    return <label className={`flex min-h-9 items-center gap-2 text-sm ${id === 'background' ? 'pl-6' : ''}`}>
      <Checkbox aria-label={tx(`resources:subagents.capability.${id}`)} checked={included || !!value?.includes(id)} disabled={disabled || included}
        onCheckedChange={checked => change(checked ? [...value ?? [], id] : value?.filter(item =>
          item !== id && !(id === 'terminal' && item === 'background')))} />
      {tx(`resources:subagents.capability.${id}`)}
    </label>;
  };
  return <Collapsible className="min-w-0 border-y border-border">
    <CollapsibleTrigger render={<Button type="button" variant="ghost" className="h-auto w-full justify-start gap-2 px-1 py-3" />}
      aria-label={tx('resources:subagents.capabilities')}>
      {tx('resources:subagents.capabilities')}
      <span className="ml-auto whitespace-normal text-right text-xs font-normal text-muted-foreground"><CapabilitySummary value={value}/></span>
      <ChevronDownIcon aria-hidden="true" className="in-aria-expanded:rotate-180"/>
    </CollapsibleTrigger>
    <CollapsiblePanel>
      <div className="grid gap-2 px-1 pb-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <label className="flex min-h-9 items-center gap-2 text-sm">
            <Switch aria-label={tx('resources:subagents.inherit')} checked={value == null} disabled={disabled} onCheckedChange={inherit => change(inherit ? undefined : [])} />
            {tx('resources:subagents.inherit')}
          </label>
          <Button type="button" size="sm" variant="outline" disabled={disabled} onClick={() => change(['read'])}>{tx('resources:subagents.preset')}</Button>
        </div>
        {value && <div>
          {option('read')}
          {option('edit')}
          {option('terminal')}
          {value.includes('terminal') && option('background')}
          {option('extensions')}
        </div>}
        {value?.length === 0 && <p className="m-0 text-xs text-muted-foreground">{tx('resources:subagents.text-only')}</p>}
      </div>
    </CollapsiblePanel>
  </Collapsible>;
}
