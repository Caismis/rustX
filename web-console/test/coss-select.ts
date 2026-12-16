import { fireEvent, screen } from '@testing-library/react';

export async function chooseCossOption(trigger: HTMLElement, option: string) {
  fireEvent.click(trigger);
  const item = await screen.findByRole('option', { name: option });
  fireEvent.pointerDown(item);
  fireEvent.click(item);
}
