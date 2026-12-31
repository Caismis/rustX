// @vitest-environment jsdom
import { expect, it } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import { CardMenu } from '../src/presentation/catalog/CardMenu';

it('gesture selects the catalog active at press across a refresh', () => {
  const selected: string[] = [];
  const menu = (catalog: string, disabled = false) => <CardMenu label="Actions"
    items={[{ id: 'move', label: 'Move', disabled }]}
    onSelect={id => selected.push(`${catalog}:${id}`)} />;
  const ui = render(menu('opened'));
  fireEvent.click(screen.getByRole('button', { name: 'Actions' }));
  ui.rerender(menu('settled'));
  const row = screen.getByRole('menuitem', { name: 'Move' });
  const pointer = { button: 0, pointerId: 3, isPrimary: true };
  fireEvent.pointerDown(row, pointer);
  ui.rerender(menu('replacement', true));
  fireEvent.pointerUp(row, pointer);
  fireEvent.click(row, { detail: 1 });
  expect(selected, 'wrong catalog selected').toEqual(['settled:move']);
});
