import { useId, useMemo } from 'react';
import clsx from 'clsx';
import { ArrowDownUp, RotateCcw } from 'lucide-react';
import type { Box3 } from 'three';
import { Button } from '@/components/ui/button';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import { Slider, SliderPrimitive } from '@/components/ui/slider';
import { sectionAxes, sectionSlider, withSectionAxis, type Section } from './section';
import { geometryPreviewCss as css } from './geometryPreviewCss';
import { Tooltip } from '../../../../presentation/primitives/Tooltip';

export type SectionControlsLabels = {
  section: string; sectionAxis: string; sectionOffset: string; sectionReverse: string; sectionReset: string; sectionHelp: string;
};
interface SectionControlsProps {
  id: string; value: Section; bounds: Box3; locale: string; unit?: string; labels: SectionControlsLabels;
  onChange(value: Section): void; onReset(): void;
}

export function SectionControls({ id, value, bounds, locale, unit, labels, onChange, onReset }: SectionControlsProps) {
  const help = useId();
  const range = useMemo(() => sectionSlider(bounds, value.axis), [bounds, value.axis]);
  const number = useMemo(() => new Intl.NumberFormat(locale, range.steps
    ? { minimumFractionDigits: range.fractionDigits, maximumFractionDigits: range.fractionDigits }
    : { maximumSignificantDigits: 17 }), [locale, range]);
  const text = (offset: number) => unit ? `${number.format(offset)} ${unit}` : number.format(offset);
  const width = `${Math.max(number.format(range.min).length, number.format(range.max).length)}ch`;
  return <div id={id} role="group" aria-label={labels.section} aria-describedby={help} className={css.sectionControls}>
    <SegmentedControl size="sm" role="group" aria-label={labels.sectionAxis}>
      {sectionAxes.map(axis => <SegmentedControlItem key={axis} type="button" className={css.sectionAxisButton} aria-pressed={value.axis === axis}
        onClick={() => onChange(withSectionAxis(value, bounds, axis))}>{axis.toUpperCase()}</SegmentedControlItem>)}
    </SegmentedControl>
    <div className={css.sectionPosition}>
      <Slider className={css.sectionSlider} min={0} max={range.steps} step={1} disabled={!range.steps} value={range.position(value.offset)}
        getAriaValueText={() => text(value.offset)} onValueChange={position => onChange({ ...value, offset: range.offset(position as number) })}>
        <SliderPrimitive.Label className={css.sectionLabel}>{labels.sectionOffset}</SliderPrimitive.Label>
      </Slider>
      <output aria-hidden="true" className={css.sectionValue}>
        <span style={{ minWidth: width }}>{number.format(value.offset)}</span>{unit && <span>{unit}</span>}
      </output>
    </div>
    <div className={css.sectionActions}>
      <Tooltip label={labels.sectionReverse} delayMs={500}>
        <Button variant="ghost" size="icon-sm" aria-label={labels.sectionReverse} aria-pressed={value.reversed} className={clsx(value.reversed && css.controlActive)}
          onClick={() => onChange({ ...value, reversed: !value.reversed })}><ArrowDownUp/></Button>
      </Tooltip>
      <Tooltip label={labels.sectionReset} delayMs={500}>
        <Button variant="ghost" size="icon-sm" aria-label={labels.sectionReset} onClick={onReset}><RotateCcw/></Button>
      </Tooltip>
    </div>
    <p id={help} className={css.sectionHelp}>{labels.sectionHelp}</p>
  </div>;
}
