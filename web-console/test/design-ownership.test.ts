import { expect, it } from 'vitest';
import { designViolations } from '../scripts/design.ts';

it.each([
  ['app/agent/Status.tsx', '<div data-disclosure-row />', true],
  ['presentation/primitives/DisclosureRow.tsx', '<div data-disclosure-header />', false],
  ['app/agent/Status.tsx', '<article data-assistant-message />', true],
  ['presentation/agent/Message.tsx', '<article data-assistant-message />', false],
  ['app/agent/Status.tsx', 'import { DisclosureRow } from "./DisclosureRow"; const title = "text-[11px]"', true],
  ['presentation/agent/Status.tsx', 'import { blockCss } from "./blockCss"; const body = `${blockCss.inset} text-sm`', true],
  ['presentation/agent/Status.tsx', 'import { blockCss } from "./blockCss"; const body = `${blockCss.inset} ${blockCss.detail}`', false],
  ['presentation/agent/Status.tsx', 'import { blockCss } from "./blockCss"; const body = "pl-[calc(22px+var(--dsh-content-font-delta,0px))]"', true],
  ['app/agent/Status.tsx', '<div className="[font-size:var(--dsh-content-font-size-secondary,13px)]" />', true],
  ['presentation/agent/blockCss.ts', 'const label = "[font-size:var(--dsh-content-font-size-secondary)]"', false],
  ['app/agent/Status.css', '.row { --message-row-height: 32px }', true],
  ['app/agent/Status.css', '.row { height: var(--message-row-height) }', false],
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
  ['app/page.css', '@media (width < 800px) { .portal { --background: pink } }', true],
  ['app/page.css', '.panel { color: var(--foreground); --local: var(--ring) }', false],
  ['app/page.css', '/* --primary: red */ .chip::before { content: "--link: blue" }', false],
  ['app/page.css', '.pane { --focus-width: 0 }', true],
  ['app/panel.tsx', '<div style={{ "--card": color }} />', true],
  ['app/panel.tsx', '<div className="dark:[--color-primary:red]" />', true],
  ['app/panel.tsx', '<div className="text-primary" />', false],
  ['app/page.ts', 'node.style.setProperty("--radius", "1px")', true],
  ['app/page.ts', 'node.style.setProperty("--progress", "55%")', false],
  ['app/page.ts', 'node.getPropertyValue("--radius")', false],
  ['app/page.ts', 'node.toggleAttribute("data-ds-dark-theme", true)', true],
  ['app/appearance.ts', 'document.body.toggleAttribute("data-ds-dark-theme", dark)', false],
  ['app/page.tsx', '<div data-ds-dark-theme />', true],
  ['app/page.tsx', '<div role="button" onClick={save} />', true],
  ['app/page.tsx', '<span role="button" tabIndex={0} onClick={save} />', true],
  ['app/page.tsx', '<span role="button" tabIndex={-1} onKeyDown={activate} onClick={save} />', true],
  ['app/page.tsx', '<span role="button" tabIndex="-1" onKeyDown={activate} onClick={save} />', true],
  ['app/page.tsx', '<span role="button" tabIndex={index} onKeyDown={activate} onClick={save} />', true],
  ['presentation/primitives/JsonTree.tsx', '<button type="button" tabIndex={current ? 0 : -1} />', false],
  ['app/page.tsx', '<span role="button" tabIndex={0} onKeyDown={activate} onClick={save} />', false],
  ['app/page.tsx', '<Button onClick={save}>Save</Button>', false],
  ['app/page.tsx', '<dialog open />', true],
  ['app/page.tsx', '<div role="dialog" aria-modal={true} />', true],
  ['app/page.tsx', '<div role="dialog" aria-modal="false" />', false],
  ['app/page.tsx', '<Modal open title="Details" />', false],
] as const)('recognizes ownership in %s with %s', (file, source, violation) => {
  expect(designViolations(file.replaceAll('/', '\\'), source)).toEqual(designViolations(file, source));
  expect(designViolations(file, source).length > 0).toBe(violation);
});

it('points to the competing declaration and its owner', () => {
  expect(designViolations('app/page.tsx', '\nconst style = { ["--primary"]: "red" }'))
    .toEqual(['src/app/page.tsx:2 Use var(--primary) from components/ui/coss.css instead of overriding it.']);
});
