import { readdirSync, readFileSync } from 'node:fs';
import { expect, it } from 'vitest';

function competingOwner(file: string, source: string): boolean {
  if (/^presentation\/primitives\/(Button|MenuSurface)\.tsx$/.test(file)) return true;
  if (!file.endsWith('.css') || file.includes('/vendor/')) return false;
  const css = source.replace(/\/\*[^]*?\*\//g, '');
  return (file !== 'presentation/theme/base.css' && /@font-face\s*\{|--font-(?:sans|mono)\s*:/.test(css))
    || (file !== 'components/ui/coss.css' && /--(?:primary|link|selection|ring)\s*:/.test(css));
}

it.each([
  ['presentation/primitives/Button.tsx', '', true],
  ['presentation/primitives/MenuSurface.tsx', '', true],
  ['components/ui/button.tsx', '', false],
  ['app/settings.css', '.panel { --link: #123; }', true],
  ['components/ui/coss.css', ':root { --link: #123; }', false],
  ['presentation/theme/shiki.css', 'body { --shiki-token-link: #123; }', false],
  ['app/editor.css', '.editor { --font-mono: monospace; }', true],
  ['app/editor.css', '@font-face { font-family: Local; }', true],
  ['presentation/theme/base.css', '@font-face { font-family: Local; }', false],
  ['presentation/markdown/vendor/content.css', '.chart { --primary: red; }', false],
] as const)('recognizes ownership in %s with %s', (file, source, violation) => {
  expect(competingOwner(file, source)).toBe(violation);
});

it('keeps the application font and accent roles with their owners', () => {
  const files = readdirSync('src', { recursive: true, encoding: 'utf8' });
  expect(files.filter(file => competingOwner(file, file.endsWith('.css') ? readFileSync(`src/${file}`, 'utf8') : ''))).toEqual([]);
});
