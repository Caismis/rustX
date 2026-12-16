import { fireEvent, within } from '@testing-library/react';

export function showSchemaJson(label: string): HTMLTextAreaElement {
  const section = [...document.querySelectorAll<HTMLElement>('[data-schema-label]')].find(section => section.dataset.schemaLabel === label);
  if (!section) throw new Error(`No schema editor for ${label}`);
  const current = within(section).queryByLabelText(label);
  if (current instanceof HTMLTextAreaElement) return current;
  fireEvent.click(within(section).getAllByRole('button', { name: 'Advanced JSON' })[0]);
  return within(section).getByLabelText(label) as HTMLTextAreaElement;
}
