import { LayoutGridIcon, ListIcon, SearchIcon } from 'lucide-react';
import { useTranslation } from '../../locale/react';
import { InputGroup, InputGroupAddon, InputGroupInput } from '@/components/ui/input-group';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';

export type CatalogView = 'cards' | 'list';

export function CatalogSearch({ label, value, onChange }: { label: string; value: string; onChange: (value: string) => void }) {
  return (
    <InputGroup className="w-[220px] max-[760px]:w-full max-[760px]:flex-1">
      <InputGroupAddon align="inline-start">
        <SearchIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
      </InputGroupAddon>
      <InputGroupInput
        size="sm"
        type="search"
        aria-label={label}
        placeholder={label}
        value={value}
        onChange={event => onChange(event.target.value)}
      />
    </InputGroup>
  );
}

export function CatalogViewSwitch({ view, onChange }: { view: CatalogView; onChange: (view: CatalogView) => void }) {
  const tx = useTranslation();
  return (
    <SegmentedControl size="sm" role="group" aria-label={tx('workflows:library.view')}>
      <SegmentedControlItem
        type="button"
        aria-pressed={view === 'cards'}
        aria-label={tx('workflows:library.view-cards')}
        onClick={() => onChange('cards')}
        className="w-8 px-0"
      >
        <LayoutGridIcon className="size-3.5" aria-hidden="true" />
      </SegmentedControlItem>
      <SegmentedControlItem
        type="button"
        aria-pressed={view === 'list'}
        aria-label={tx('workflows:library.view-list')}
        onClick={() => onChange('list')}
        className="w-8 px-0"
      >
        <ListIcon className="size-3.5" aria-hidden="true" />
      </SegmentedControlItem>
    </SegmentedControl>
  );
}
