import type { ReactNode } from 'react';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';

/** One exclusive choice among a few peer options, such as recipients or a list filter. */
export function FleetSegments<T extends string>({ label, value, options, onChange, disabled }: {
  label: string;
  value: T;
  options: readonly { value: T; label: string; icon?: ReactNode; count?: number }[];
  onChange: (value: T) => void;
  disabled?: boolean;
}) {
  return <SegmentedControl size="sm" role="group" aria-label={label}>
    {options.map(option => <SegmentedControlItem key={option.value} type="button" disabled={disabled} aria-pressed={value === option.value}
      onClick={() => onChange(option.value)} className="gap-1.5">
      {option.icon}{option.label}
      {option.count !== undefined && <span className="tabular-nums text-muted-foreground">{option.count}</span>}
    </SegmentedControlItem>)}
  </SegmentedControl>;
}
