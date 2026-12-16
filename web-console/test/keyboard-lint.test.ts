import { expect, it } from 'vitest';
import { keyboardChanges, keyboardSite } from '../scripts/keyboard.ts';

function site(owner: string, handler: string, line = 1, path = 'src/foo/Card.tsx') {
  const source = '\n'.repeat(line - 1) + `function ${owner}() { return (\n<div onClick={${handler}} />); }`;
  return keyboardSite(source, { category: 'lint/a11y/useKeyWithClickEvents', location: { path, start: { line: line + 1, column: 1 } } });
}

it('keeps an exception local to one component and one command across line and platform changes', () => {
  const old = site('Card', 'open');
  expect(site('Card', 'open', 4, 'src\\foo\\Card.tsx')).toBe(old);
  expect(keyboardChanges([old], new Map([[old, [5]]]))).toEqual([]);
  for (const moved of [site('OtherCard', 'open'), site('Card', 'deleteItem')]) {
    expect(keyboardChanges([old], new Map([[moved, [2]]]))).toHaveLength(2);
  }
});

it('rejects duplicate commands and stale exceptions', () => {
  const old = site('Card', 'open');
  expect(keyboardChanges([old], new Map([[old, [2, 4]]]))).toEqual([expect.stringContaining('line 4')]);
  expect(keyboardChanges([old], new Map())).toEqual([expect.stringContaining('retired')]);
});
