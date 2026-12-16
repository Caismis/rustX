import { useId, useMemo } from 'react';
import clsx from 'clsx';
import type { Box3 } from 'three';
import { Button } from '@/components/ui/button';
import { sectionAxes, sectionSlider, withSectionAxis, type Section } from './section';
import { geometryPreviewCss as css } from './geometryPreviewCss';

export type SectionControlsLabels = {
  section: string; sectionAxis: string; sectionOffset: string; sectionReverse: string; sectionReset: string; sectionHelp: string;
};
interface SectionControlsProps {
  id: string; value: Section; bounds: Box3; locale: string; unit?: string; labels: SectionControlsLabels;
  onChange(value: Section): void; onReset(): void;
}

export function SectionControls({ id, value, bounds, locale, unit, labels, onChange, onReset }: SectionControlsProps) {
  const axisLabel = useId(), slider = useId(), help = useId();
  const range = useMemo(() => sectionSlider(bounds, value.axis), [bounds, value.axis]);
  const number = useMemo(() => new Intl.NumberFormat(locale, range.steps
    ? { minimumFractionDigits: range.fractionDigits, maximumFractionDigits: range.fractionDigits }
    : { maximumSignificantDigits: 17 }), [locale, range]);
  const text = (offset: number) => unit ? `${number.format(offset)} ${unit}` : number.format(offset);
  const width = `${Math.max(number.format(range.min).length, number.format(range.max).length)}ch`;
  return <div id={id} role="group" aria-label={labels.section} aria-describedby={help} className={css.sectionControls}>
    <span id={axisLabel} className={css.sectionLabel}>{labels.sectionAxis}</span>
    <div role="group" aria-labelledby={axisLabel} className={css.sectionAxis}>
      {sectionAxes.map(axis => <Button key={axis} variant="ghost" size="sm" aria-pressed={value.axis === axis}
        className={clsx(css.sectionAxisButton, value.axis === axis && css.controlActive)}
        onClick={() => onChange(withSectionAxis(value, bounds, axis))}>{axis.toUpperCase()}</Button>)}
    </div>
    <div className={css.sectionPosition}>
      <label htmlFor={slider} className={css.sectionLabel}>{labels.sectionOffset}</label>
      <input id={slider} type="range" className={css.sectionSlider} min={0} max={range.steps} step={1}
        disabled={!range.steps} value={range.position(value.offset)} aria-valuetext={text(value.offset)}
        onChange={event => onChange({ ...value, offset: range.offset(event.currentTarget.valueAsNumber) })}/>
      <output htmlFor={slider} aria-hidden="true" className={css.sectionValue}>
        <span className={css.sectionNumber} style={{ minWidth: width }}>{number.format(value.offset)}</span>{unit && <span>{unit}</span>}
      </output>
    </div>
    <Button variant="ghost" size="sm" aria-pressed={value.reversed} className={clsx(value.reversed && css.controlActive)}
      onClick={() => onChange({ ...value, reversed: !value.reversed })}>{labels.sectionReverse}</Button>
    <Button variant="ghost" size="sm" onClick={onReset}>{labels.sectionReset}</Button>
    <p id={help} className={css.sectionHelp}>{labels.sectionHelp}</p>
  </div>;
}
