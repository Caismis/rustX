import { act, cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import { CompactionCheckpoint } from '../src/app/agent/CompactionCheckpoint';
import { CompactionMessage } from '../src/presentation/agent/Message';
import { projectionHead } from './fixture';
import { localeController } from '../src/locale/controller';
afterEach(() => { cleanup(); act(() => localeController.setLocale('en')); });

it.each([false,true])('shows only the DSH marker until expanded, without model-projection metadata (inherited=%s)', inherited => {
  const head = projectionHead('## Earlier work\n\nKeep  the English words.\n\n- Continue here', inherited);
  const ui = render(<CompactionCheckpoint head={head}/>);
  const trigger = ui.getByRole('button', { name: 'Context compacted · View compaction summary' });
  expect(trigger.getAttribute('aria-expanded')).toBe('false');
  expect(trigger.textContent).not.toContain('Earlier work');
  expect(ui.container.textContent).not.toMatch(/projection|frontier|conv_/i);
  fireEvent.click(trigger);
  expect(ui.getByRole('heading', { name: 'Earlier work' })).toBeTruthy();
  expect(ui.getByRole('listitem').textContent).toBe('Continue here');
  expect(ui.container.textContent).not.toMatch(/Historical model|Inspect projected|Origin:|canonical frontier/);
  expect(ui.container.querySelector('[data-chat-anchor-key]')).toBeNull();
  fireEvent.click(trigger);
  expect(ui.queryByRole('heading', { name: 'Earlier work' })).toBeNull();
});
it('a running command has the DSH compact title/shimmer and no empty disclosure', () => {
  const ui = render(<CompactionMessage title="compact" summary="Compacting context…" running/>);
  const trigger = ui.getByRole('button', { name: 'compact · Compacting context…' });
  expect((trigger as HTMLButtonElement).disabled).toBe(true);
  expect(trigger.hasAttribute('aria-expanded')).toBe(false);
  expect(ui.container.querySelector('[data-shimmer]')).toBeTruthy();
  expect(ui.container.querySelector('[data-compaction-marker]')).toBeNull();
  expect(ui.container.querySelector('[data-compaction-body]')).toBeNull();
});
it('missing summary is explicitly unavailable and never opens an empty body', () => {
  const ui = render(<CompactionCheckpoint head={{ ...projectionHead(), summary_preview: null }}/>);
  expect((ui.getByRole('button', { name: 'Context compacted · Compaction summary unavailable' }) as HTMLButtonElement).disabled).toBe(true);
});

it('expansion renders the compaction record summary without a second read', () => {
  const head = { ...projectionHead('Bounded prefix'), summary_preview: { text: '## Full summary\n\nOriginal continuation facts.', truncated: false } };
  const ui = render(<CompactionCheckpoint head={head}/>);
  fireEvent.click(ui.getByRole('button'));
  expect(ui.getByRole('heading', { name: 'Full summary' })).toBeTruthy();
  fireEvent.click(ui.getByRole('button')); fireEvent.click(ui.getByRole('button'));
  expect(ui.getByRole('heading', { name: 'Full summary' })).toBeTruthy();
});
it('a truncated record summary discloses its truncation', () => {
  const head = { ...projectionHead('Visible summary preview'), summary_preview: { text: 'Visible summary preview', truncated: true } };
  const ui = render(<CompactionCheckpoint head={head}/>);
  fireEvent.click(ui.getByRole('button'));
  expect(ui.getByText('Visible summary preview')).toBeTruthy();
  expect(ui.container.textContent).toContain('truncated');
});
it('a replacement checkpoint never borrows the previous expanded summary', () => {
  const first = { ...projectionHead('first prefix'), summary_preview: { text: 'FIRST COMPLETE SUMMARY', truncated: false } };
  const second = { ...first, checkpoint_id: 'replacement-checkpoint', activation_id: '2', summary_preview: { text: 'SECOND COMPLETE SUMMARY', truncated: false } };
  const view = render(<CompactionCheckpoint head={first}/>);
  fireEvent.click(view.getByRole('button'));
  expect(view.getByText('FIRST COMPLETE SUMMARY')).toBeTruthy();
  view.rerender(<CompactionCheckpoint head={second}/>);
  expect(view.queryByText('FIRST COMPLETE SUMMARY')).toBeNull();
  // Expansion is a view preference, so the replacement record keeps the open
  // marker and shows only its own summary.
  expect(view.getByRole('button').getAttribute('aria-expanded')).toBe('true');
  expect(view.getByText('SECOND COMPLETE SUMMARY')).toBeTruthy();
});

it('never names a compacted range from retained projection counts', () => {
  // original_items counts originals still in the projection, not what the summary covered.
  const head = { ...projectionHead('kept body'), original_items: 2, derived_items: 3 };
  const ui = render(<CompactionCheckpoint head={head}/>);
  const trigger = ui.getByRole('button', { name: 'Context compacted · View compaction summary' });
  expect(trigger.textContent).not.toMatch(/\d/);
  expect(trigger.textContent).not.toContain('kept body');
  fireEvent.click(trigger);
  expect(ui.container.textContent).toContain('kept body');
});

it('names the disclosure in Chinese', () => {
  act(() => localeController.setLocale('zh'));
  const ui = render(<CompactionCheckpoint head={{ ...projectionHead('保留正文'), original_items: 2, derived_items: 3 }}/>);
  const trigger = ui.getByRole('button', { name: '上下文已压缩 · 点击查看压缩摘要' });
  expect(trigger.getAttribute('aria-expanded')).toBe('false');
});

it('a new but equal head keeps the disclosure open across reconnect', () => {
  const head = { ...projectionHead('Stable summary body'), summary_preview: { text: 'STABLE SUMMARY', truncated: false } };
  const view = render(<CompactionCheckpoint head={head}/>);
  fireEvent.click(view.getByRole('button'));
  expect(view.getByRole('button').getAttribute('aria-expanded')).toBe('true');
  view.rerender(<CompactionCheckpoint head={{ ...head }}/>);
  expect(view.getByRole('button').getAttribute('aria-expanded')).toBe('true');
  expect(view.getByText('STABLE SUMMARY')).toBeTruthy();
  fireEvent.keyDown(view.getByRole('button'), { key: ' ' });
  fireEvent.keyUp(view.getByRole('button'), { key: ' ' });
  fireEvent.click(view.getByRole('button'));
  expect(view.getByRole('button').getAttribute('aria-expanded')).toBe('false');
});
