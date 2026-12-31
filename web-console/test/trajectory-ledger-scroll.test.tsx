import { act, cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { TrajectoryLedger } from '../src/app/trajectory/TrajectoryLedger';
import type { TrajectoryLedgerRow } from '../src/app/trajectory/layout';
import type { TrajectoryRowActions } from '../src/app/trajectory/TrajectoryRow';
const originalScrollTo = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollTo');
beforeEach(() => {
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(500);
  vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(800);
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(500);
  Object.defineProperty(HTMLElement.prototype, 'scrollTo', { configurable: true, value: function (this: HTMLElement, options: ScrollToOptions | number) {
    this.scrollTop = typeof options === 'number' ? options : options.top ?? 0;
  } });
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); if (originalScrollTo) Object.defineProperty(HTMLElement.prototype, 'scrollTo', originalScrollTo); else Reflect.deleteProperty(HTMLElement.prototype, 'scrollTo'); });
const actions: TrajectoryRowActions = { select: () => {}, toggleTurn: () => {}, toggleCalls: () => {}, foldableTurns: new Set(), callOwners: new Set(), requestNumbers: new Map() };
const rows = (count: number): TrajectoryLedgerRow[] => Array.from({ length: count }, (_, index) => ({ display_key: 'row-' + index, kind: 'summary', height: 30, turnStart: false, callsOwner: 'message-' + index, summary: 'Record ' + index }));
function fixture(count: number, options: { loading?: boolean; canLoadEarlier?: boolean; loadEarlier?: () => void } = {}) {
  let current = rows(count);
  const ledger = () => <TrajectoryLedger ref={null} rows={current} first={current[0]?.display_key} onFocused={() => {}} folded={new Set()} focusedIds={null} actions={actions} close={() => {}} loadEarlier={options.loadEarlier ?? (() => {})} canLoadEarlier={options.canLoadEarlier ?? false} loading={!!options.loading} searching={false}/>;
  const ui = render(ledger()), pane = ui.getByRole('table');
  let offset = 0;
  Object.defineProperty(pane, 'scrollHeight', { configurable: true, get: () => current.length * 30 });
  Object.defineProperty(pane, 'scrollTop', { configurable: true, get: () => offset, set: (value: number) => { offset = Math.max(0, Math.min(value, current.length * 30 - 500)); } });
  const prepend = async (n: number, loading: boolean) => {
    current = [...rows(n).map((row, index) => ({ ...row, display_key: 'prefix-' + (current.length + index) })), ...current];
    options.loading = loading;
    await act(async () => ui.rerender(ledger()));
  };
  return { pane, prepend, update: async (count: number) => { current = rows(count); await act(async () => ui.rerender(ledger())); } };
}
it('preserves off-tail reading position across 100 → 101 appends and fold/filter transitions through the threshold', async () => {
  const f = fixture(100); f.pane.scrollTop = 900; fireEvent.scroll(f.pane);
  await f.update(100); expect(f.pane.scrollTop).toBe(900);
  await f.update(101); expect(f.pane.scrollTop).toBe(900);
  await f.update(90); expect(f.pane.scrollTop).toBe(900);
  await f.update(101); expect(f.pane.scrollTop).toBe(900);
});
it('continues following the tail when an append enables virtualization', async () => {
  const f = fixture(100); f.pane.scrollTop = 2500; fireEvent.scroll(f.pane);
  await f.update(101); expect(f.pane.scrollTop).toBe(2530);
});
it('pages in older history once per top anchor when the reader reaches the top edge', () => {
  const loadEarlier = vi.fn();
  const f = fixture(100, { canLoadEarlier: true, loadEarlier });
  f.pane.scrollTop = 40; fireEvent.scroll(f.pane);
  expect(loadEarlier).not.toHaveBeenCalled();
  fireEvent.wheel(f.pane, { deltaY: -20 });
  f.pane.scrollTop = 20; fireEvent.scroll(f.pane);
  expect(loadEarlier).toHaveBeenCalledTimes(1);
  fireEvent.scroll(f.pane);
  expect(loadEarlier).toHaveBeenCalledTimes(1);
  f.pane.scrollTop = 200; fireEvent.scroll(f.pane);
  fireEvent.keyDown(f.pane, { key: 'Home' });
  f.pane.scrollTop = 20; fireEvent.scroll(f.pane);
  expect(loadEarlier).toHaveBeenCalledTimes(2);
});

it('keeps the reader on the same trace row while initial history pages arrive', async () => {
  const f = fixture(40, { loading: true });
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    const index = this.getAttribute('aria-rowindex');
    return index ? new DOMRect(0, (Number(index) - 1) * 30 - f.pane.scrollTop, 800, 30) : new DOMRect(0, 0, 800, 500);
  });
  f.pane.scrollTop = 100;
  fireEvent.scroll(f.pane);
  await f.prepend(12, true);
  expect(f.pane.scrollTop).toBe(460);
  await f.prepend(64, false);
  expect(f.pane.scrollTop).toBe(2380);
});
