import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { Input } from '../src/presentation/primitives/Input';
import { Spinner } from '../src/components/ui/spinner';
import { StateDot } from '../src/presentation/primitives/StateDot';
import { Switch } from '../src/presentation/primitives/Switch';

afterEach(cleanup);

it('toggles a labelled switch through the owner callback', () => {
  const onChange = vi.fn();
  render(<Switch checked={false} onChange={onChange} label="Enable tool"/>);
  fireEvent.click(screen.getByRole('switch', { name: 'Enable tool' }));
  expect(onChange).toHaveBeenCalledWith(true);
});

it('renders an icon input as a coss input group', () => {
  render(<Input aria-label="Search" icon={<svg data-testid="icon"/>}/>);
  const input = screen.getByRole('textbox', { name: 'Search' });
  expect(input.closest('[data-slot=input-group]')).not.toBeNull();
  expect(screen.getByTestId('icon').closest('[data-slot=input-group-addon]')).not.toBeNull();
});

it('announces a standalone spinner once and keeps the decorative running dot silent', () => {
  const { container } = render(<><Spinner /><StateDot state="ongoing" /></>);
  expect(screen.getByRole('status').getAttribute('aria-label')?.trim()).toBeTruthy();
  const dot = container.querySelector('[data-state="ongoing"]');
  expect(dot?.getAttribute('aria-hidden')).toBe('true');
  expect(dot?.hasAttribute('role')).toBe(false);
  expect(dot?.hasAttribute('aria-label')).toBe(false);
});
