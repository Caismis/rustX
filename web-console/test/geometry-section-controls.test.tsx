import { cleanup, fireEvent, render, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { Box3, Vector3 } from 'three';
import { SectionControls, type SectionControlsLabels } from '../src/app/components/documents/geometry/SectionControls';
import { sectionSlider, type Section } from '../src/app/components/documents/geometry/section';
import { en, zh } from '../src/locale/dictionaries/geometry';

afterEach(cleanup);
const bounds = new Box3(new Vector3(-2, -3, 4), new Vector3(4, 3, 8));
const value: Section = { enabled: true, axis: 'z', offset: 6, reversed: false };
function setup(options: { value?: Section; bounds?: Box3; labels?: SectionControlsLabels; locale?: string; unit?: string } = {}) {
  const onChange = vi.fn(), onReset = vi.fn(), labels = options.labels ?? en;
  const ui = render(<SectionControls id="section" value={options.value ?? value} bounds={options.bounds ?? bounds} locale={options.locale ?? 'en'}
    unit={options.unit ?? 'm'} labels={labels} onChange={onChange} onReset={onReset}/>);
  return { ...ui, onChange, onReset, slider: ui.getByLabelText(labels.sectionOffset, { selector: 'input' }) as HTMLInputElement };
}

it('offers X, Y and Z with the current axis pressed and centers a newly chosen axis', () => {
  const ui = setup(), section = ui.getByRole('group', { name: en.section });
  const axis = within(section).getByRole('group', { name: en.sectionAxis });
  expect(within(axis).getAllByRole('button').map(button => button.textContent)).toEqual(['X', 'Y', 'Z']);
  expect(within(axis).getByRole('button', { name: 'Z' }).getAttribute('aria-pressed')).toBe('true');
  fireEvent.click(within(axis).getByRole('button', { name: 'X' }));
  expect(ui.onChange).toHaveBeenCalledExactlyOnceWith({ ...value, axis: 'x', offset: 1 });
});

it('shows adjacent positions distinctly at step precision with the unit', () => {
  const million = new Box3(new Vector3(0, 0, 1e6), new Vector3(1, 1, 1e6 + 1));
  const ui = setup({ value: { ...value, offset: 1e6 }, bounds: million }), range = sectionSlider(million, 'z');
  const number = new Intl.NumberFormat('en', range.format);
  const first = ui.slider.getAttribute('aria-valuetext');
  expect(first).toBe(`${number.format(range.offset(0))} m`);
  expect(first).not.toBe(`${number.format(range.offset(1))} m`);
  fireEvent.change(ui.slider, { target: { value: '1' } });
  expect(ui.onChange).toHaveBeenLastCalledWith({ ...value, offset: range.offset(1) });
});

it('distinguishes the endpoints of a sub-1e-20 axis in the label and announcement', () => {
  const tiny = new Box3(new Vector3(0, 0, 0), new Vector3(1, 1, 1e-22));
  const start = setup({ value: { ...value, offset: 0 }, bounds: tiny }), first = start.slider.getAttribute('aria-valuetext');
  const shown = start.container.querySelector('output')!.textContent;
  cleanup();
  const end = setup({ value: { ...value, offset: 1e-22 }, bounds: tiny });
  expect(end.slider.getAttribute('aria-valuetext')).not.toBe(first);
  expect(end.container.querySelector('output')!.textContent).not.toBe(shown);
  expect(end.slider.getAttribute('aria-valuetext')).toBe('1.000E-22 m');
});

it('maps the last slider position to the exact maximum', () => {
  const z = new Box3(new Vector3(0, 0, 100), new Vector3(1, 1, 104)), range = sectionSlider(z, 'z');
  const ui = setup({ value: { ...value, offset: 100 }, bounds: z });
  expect(ui.slider.max).toBe('1000');
  fireEvent.change(ui.slider, { target: { value: String(range.steps) } });
  expect(ui.onChange).toHaveBeenLastCalledWith({ ...value, offset: 104 });
});

it('disables the slider on a zero-extent axis', () => {
  const flat = new Box3(new Vector3(0, 0, .25), new Vector3(1, 1, .25));
  const ui = setup({ value: { ...value, offset: .25 }, bounds: flat });
  expect(ui.slider.getAttribute('aria-valuetext')).toBe('0.25 m');
  expect(ui.getByText('0.25')).toBeTruthy();
  expect(ui.slider.disabled).toBe(true);
  expect(ui.slider.max).toBe('0');
});

it('toggles the retained side and resets the section', () => {
  const ui = setup();
  fireEvent.click(ui.getByRole('button', { name: en.sectionReverse }));
  expect(ui.onChange).toHaveBeenLastCalledWith({ ...value, reversed: true });
  fireEvent.click(ui.getByRole('button', { name: en.sectionReset }));
  expect(ui.onReset).toHaveBeenCalledOnce();
});

it('describes the group with its help text', () => {
  const ui = setup(), group = ui.getByRole('group', { name: en.section }), id = group.getAttribute('aria-describedby');
  expect(id).toBeTruthy();
  expect(document.getElementById(id!)?.textContent).toBe(en.sectionHelp);
});

it('renders the Chinese labels and unit', () => {
  const ui = setup({ labels: zh, locale: 'zh', unit: zh.meter });
  expect(ui.getByRole('group', { name: zh.section })).toBeTruthy();
  expect(ui.getByRole('group', { name: zh.sectionAxis })).toBeTruthy();
  expect(ui.getByRole('button', { name: zh.sectionReverse })).toBeTruthy();
  expect(ui.getByRole('button', { name: zh.sectionReset })).toBeTruthy();
  expect(ui.slider.getAttribute('aria-valuetext')).toBe('6.000 米');
});
