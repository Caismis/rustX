// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/react';
import { SettingsBackButton } from '../src/presentation/settings/SettingsPageShell';

afterEach(cleanup);

it('the breadcrumb navigation landmark carries an accessible name', () => {
  // An unlabelled <nav> collides with the "Settings pages" rail landmark for
  // assistive technology; the breadcrumb must introduce itself.
  render(<SettingsBackButton label="Model Settings" onClick={() => {}} />);
  const nav = screen.getByRole('navigation');
  expect(nav.getAttribute('aria-label')).toBe('Back navigation');
});
