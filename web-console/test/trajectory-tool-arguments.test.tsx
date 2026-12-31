import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { CellContent, listText } from '../src/app/trajectory/TrajectoryCell';
import { TrajectoryInspector } from '../src/app/trajectory/TrajectoryInspector';
import { projectTrajectory, trajectoryItems, isInspectable, type InspectableDisplayItem } from '../src/app/trajectory/layout';
import { searchItems } from '../src/app/trajectory/search';
import { translator } from '../src/locale/translation';
import { toolDetail, traceTool } from './trace-fixture';

const tx = translator('en');
afterEach(cleanup);
const preview = (text: string, truncated = false) => ({ text, truncated });

it('shows the same root fields in search, the tool cell and the inspector', () => {
  const args = { command: 'ls -la', elevation_reason: 'declared value' };
  const raw = JSON.stringify(args), record = traceTool(1), detail = toolDetail(1);
  record.tool!.arguments = preview(raw);
  record.tool!.name = 'lookup';
  detail.tool!.arguments = { value: args, truncated: false };
  detail.tool!.source = null;
  const frozen = JSON.stringify({ record, detail });
  const projection = projectTrajectory(tx, [record]);
  const item = trajectoryItems(tx, projection).find(isInspectable)!;
  expect(listText(tx, item)).toBe(`lookup ${raw}`);
  const cell = render(<CellContent item={item}/>);
  expect(cell.container.textContent).toBe(`lookup${raw}→ls -la`);
  expect(searchItems(projection, 'ls -la')?.size).toBe(1);
  expect(searchItems(projection, 'declared value')?.size).toBe(1);
  cell.unmount();
  render(<TrajectoryInspector item={item} facet="input" detail={detail} records={[record]} onFacet={vi.fn()} onLoadDetail={vi.fn()} onClose={vi.fn()} onOpen={vi.fn()} executions={new Map()} requestNumbers={new Map()} completeHistory/>);
  expect(screen.getByRole('tree', { name: 'Payload JSON' }).textContent).toContain('elevation_reason');
  expect(screen.getByText('"declared value"')).toBeTruthy();
  expect(JSON.stringify({ record, detail })).toBe(frozen);
});

it.each([
  ['{"command":"ls -la"}', false],
  ['{"elevation_reason":"outer reason","command":"bounded input', true],
  ['{"elevation_reason":"outer reason","n":18446744073709551615,"decimal":1.0000,"exponent":1e400}', false],
  ['{"arguments":{"elevation_reason":"business reason"},"elevation_reason":"outer reason"}', false],
  ['{"command":"done","elevation_reason":"truncated outer', true],
  ['{"elevation_reason":"truncated before business', true],
  ['{"arguments":null}', false],
  ['{"arguments":[]}', false],
  ['{"command":"malformed complete', false],
  ['{"arguments":{"first":1},"arguments":{"last":2}}', false],
] as const)('preserves authored arguments in %s', (raw, truncated) => {
  const record = traceTool(2);
  record.tool!.arguments = preview(raw, truncated);
  const item: InspectableDisplayItem = { type: 'RecordRow', record, display_key: record.id, owner_record_id: record.id, facet: 'overview', label: '', preview: '' };
  const text = listText(tx, item);
  expect(text).toBe(`bash ${raw}`);
  const ui = render(<CellContent item={item}/>);
  expect(ui.container.querySelector('[class*="tj-toolcallpayload"]')?.textContent).toBe(raw);
});

it('searches root and nested business fields', () => {
  const raw = '{"arguments":{"arguments":{"query":"nested business"},"mode":"business mode","elevation_reason":"business reason"},"elevation_reason":"root value"}';
  const record = traceTool(3);
  record.tool!.arguments = preview(raw);
  const projection = projectTrajectory(tx, [record]);
  for (const query of ['nested business', 'business mode', 'business reason', 'root value']) expect(searchItems(projection, query)?.size).toBe(1);
});
