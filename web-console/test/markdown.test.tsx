import { markdownMarkup } from './markdown-markup';
import { afterEach, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, waitFor } from '@testing-library/react';
import { AssistantMarkdown } from '../src/presentation/markdown/AssistantMarkdown';
import { ExpressEventContext } from '../src/presentation/markdown/ExpressCard';
import { MarkdownText } from '../src/presentation/markdown/MarkdownText';
afterEach(cleanup);
const document = '# Heading\n\nText **bold** and *emphasis* [link](https://example.com) `inline`.\n\n> Quote\n\n1. First\n2. Second\n\n- Other\n\n| A | B |\n| - | - |\n| x | y |\n\n```rust\nfn main() {}\n```\n\nMath $x^2$ and \\(y\\).\n\n$$\na+b\n$$\n\nBad $\\notacommand$';
it('renders rich semantic content and math, with safe malformed fallback', () => {
  const { container } = render(<MarkdownText text={document} />);
  for (const tag of ['h1', 'strong', 'em', 'a', 'code', 'blockquote', 'ol', 'ul', 'table', 'pre', '.katex']) expect(container.querySelector(tag)).not.toBeNull();
  expect(container.querySelector('a')?.rel).toBe('noopener noreferrer');
});
for (const step of [1, 3, 11]) it(`settles awkward chunks into identical rich output (${step})`, () => {
  const live = render(<MarkdownText text="" streaming />);
  for (let end = step; end < document.length; end += step) live.rerender(<MarkdownText text={document.slice(0, end)} streaming />);
  live.rerender(<MarkdownText text={document} />);
  const once = render(<MarkdownText text={document} />);
  expect(markdownMarkup(live.container)).toBe(markdownMarkup(once.container));
});
it('never executes HTML or unsafe links while only explicit HTTPS images load', () => {
  const { container } = render(<MarkdownText text={'<script>alert(1)</script>\n\n[x](javascript:alert%281%29) ![local](/etc/passwd) ![remote](https://images.example.invalid/remote.png)\n\n$\\href{javascript:alert(1)}{bad}$'} />);
  expect(container.querySelector('script,iframe')).toBeNull();
  expect([...container.querySelectorAll('img')].map(image => image.getAttribute('src'))).toEqual(['https://images.example.invalid/remote.png']);
  expect(container.querySelector('[href^="javascript:"]')).toBeNull();
  expect(container.textContent).toContain('local');
});

it('retains one current open-code node, with no historical AST chain per chunk', async () => {
  const { IncrementalMarkdownParser } = await import('../src/presentation/markdown/incremental');
  const { parseGfm } = await import('../src/presentation/markdown/parse');
  const parser = new IncrementalMarkdownParser(parseGfm);
  let source = '```rust\n';
  for (let line = 0; line < 1200; line++) { source += `let v${line} = ${line};\n`; parser.update(source); }
  const seen = new Set<object>(); let codeNodes = 0; let retainedStringUnits = 0;
  function visit(value: unknown) {
    if (typeof value === 'string') { retainedStringUnits += value.length; return; }
    if (!value || typeof value !== 'object' || seen.has(value)) return;
    seen.add(value);
    if ('type' in value && value.type === 'code') codeNodes++;
    for (const child of Object.values(value)) visit(child);
  }
  visit(parser);
  expect(codeNodes).toBe(1);
  expect(retainedStringUnits).toBeLessThan(source.length * 4);
  expect(seen.size).toBeLessThan(30);
  const closed = parser.update(`${source}\`\`\`\n\nafter`);
  expect([...closed.frozen, ...closed.tail].find(block => block.node.type === 'code')?.node)
    .toEqual(parseGfm(`${source}\`\`\`\n\nafter`).children[0]);
});

it('shows a pending inline view while reading Express and interleaves the result with prose', () => {
  const before = 'Market summary.\n\n';
  const open = before + '<a2ui>\nroot = Column([Stat("Sales", 42), Text("Settled state")])';
  const view = render(<AssistantMarkdown text={open} streaming/>);
  expect(view.getByRole('status').textContent).toContain('Preparing inline view');
  expect(view.container.textContent).not.toContain('root = Column');
  view.rerender(<AssistantMarkdown text={open + '\n</a2ui>\n\nClosing note.'}/>);
  expect(view.queryByRole('status')).toBeNull();
  expect(view.container.textContent).toMatch(/Market summary.*Sales42.*Settled state.*Closing note/s);
});

it('renders a fenced sample only when it explicitly wraps the A2UI surface', () => {
  const sample = render(<AssistantMarkdown text={'```A2UI\nroot = Text("Sample")\n```'}/>);
  expect(sample.container.querySelector('pre')?.textContent).toContain('root = Text("Sample")');
  expect(sample.queryByText('Sample')).toBeNull();
  for (const language of ['xml', 'a2ui']) {
    const live = render(<AssistantMarkdown text={`\`\`\`${language}\n<a2ui>\nroot = Text("Inline view")\n</a2ui>\n\`\`\``}/>);
    expect(live.getByText('Inline view')).toBeTruthy();
    expect(live.container.querySelector('pre')).toBeNull();
    live.unmount();
  }
});

it('keeps literal wrapper lines in multiline code spans and HTML comments as prose', () => {
  const literals = [
    'Use `code\n<a2ui>\nmore` in prose.\n\nAfter.',
    'Before.\n\n<!--\n<a2ui>\nroot = Text("Hidden")\n</a2ui>\n-->\n\nAfter.',
  ];
  for (const text of literals) for (const streaming of [false, true]) {
    const view = render(<AssistantMarkdown text={text} streaming={streaming}/>);
    expect(view.container.querySelector('[data-a2ui-express], [data-a2ui-invalid]')).toBeNull();
    expect(view.queryByRole('status')).toBeNull();
    expect(view.container.textContent).toContain('<a2ui>');
    expect(view.container.textContent).toContain('After.');
    view.unmount();
  }
});

it('keeps literal wrappers while streaming and still extracts a later surface', () => {
  const prefix = 'Use `code\n<a2ui>\nmore` in prose.\n\n<!--\n<a2ui>\nroot = Text("Hidden")\n</a2ui>\n-->\n\n';
  const view = render(<AssistantMarkdown text={prefix} streaming/>);
  expect(view.container.querySelector('[data-a2ui-express], [data-a2ui-invalid]')).toBeNull();
  expect(view.queryByRole('status')).toBeNull();
  view.rerender(<AssistantMarkdown text={`${prefix}<a2ui>\nroot = Text("Real surface")\n</a2ui>`} streaming/>);
  expect(view.getAllByText('Real surface')).toHaveLength(1);
  expect(view.container.querySelectorAll('[data-a2ui-express]')).toHaveLength(1);
});

it('starts a surface on a wrapper line that directly follows prose', () => {
  const view = render(<AssistantMarkdown text={'Detail:\n<a2ui>\nroot = Text("Attached")\n</a2ui>\n\nAfter.'}/>);
  expect(view.getByText('Attached')).toBeTruthy();
  expect(view.container.querySelector('p')?.textContent).toBe('Detail:');
  expect(view.container.textContent).toContain('After.');
});

it('retains a bound control edit across an unrelated append past 64 inline views', () => {
  const surfaces = Array.from({ length: 65 }, (_, index) => `<a2ui>\n$/value = false\nroot = CheckBox("Toggle ${index}", value=$/value)\n</a2ui>`).join('\n\n');
  const text = `${surfaces}\n\nTail.`;
  const view = render(<AssistantMarkdown text={text}/>);
  const boxes = view.getAllByRole('checkbox') as HTMLInputElement[];
  expect(boxes).toHaveLength(65);
  fireEvent.click(boxes[0]);
  expect(boxes[0].checked).toBe(true);
  view.rerender(<AssistantMarkdown text={`${text}\n\nMore.`}/>);
  const appended = view.getAllByRole('checkbox') as HTMLInputElement[];
  expect(appended[0].checked).toBe(true);
  expect(appended[64].checked).toBe(false);
}, 30000);

it('resolves references, images and footnotes across an inline view', () => {
  const card = '<a2ui>\nroot = Text("Card")\n</a2ui>';
  const view = render(<AssistantMarkdown text={`See [the site][site]. ![diagram][pic] Note.[^1]\n\n${card}\n\n[site]: https://example.com/\n\n[pic]: https://example.com/d.png\n\n[^1]: Body.`}/>);
  expect(view.container.querySelector('a')?.getAttribute('href')).toBe('https://example.com/');
  expect(view.container.querySelector('img')?.getAttribute('src')).toBe('https://example.com/d.png');
  expect(view.container.querySelector('sup')?.textContent).toBe('1');
  expect(view.container.querySelectorAll('[data-footnotes]')).toHaveLength(1);
  expect(view.container.textContent).toContain('Body.');
});

it.each(['\uFEFF', '$$\nx^2\n\n'])('keeps following prose after an inline view with leading %j', leading => {
  const text = `${leading}Before the card.\n\n<a2ui>\nroot = Text("A card")\n</a2ui>\n\n[Guide][guide]\n\n[guide]: https://example.com/guide`;
  const view = render(<AssistantMarkdown text={text}/>);
  const card = view.getByText('A card');
  const link = view.getByRole('link', { name: 'Guide' });
  expect(link.getAttribute('href')).toBe('https://example.com/guide');
  expect(card.compareDocumentPosition(link) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
});

it('renders an unclosed inline view as an invalid card once settled', async () => {
  const text = 'Summary.\n\n<a2ui>\nroot = Text("unfinished")';
  const view = render(<AssistantMarkdown text={text} streaming/>);
  expect(view.getByRole('status').textContent).toContain('Preparing inline view');
  view.rerender(<AssistantMarkdown text={text}/>);
  const note = await view.findByRole('note');
  expect(note.textContent).toContain('This inline view couldn’t be displayed.');
  expect(note.querySelector('details')?.open).toBe(false);
  expect(note.querySelector('code')?.textContent).toContain('root = Text("unfinished")');
  expect(view.container.querySelector('[data-a2ui-invalid]')).toBe(note);
});

it('disables a playground pressable whose event cannot be delivered', async () => {
  const send = vi.fn();
  const card = '<a2ui>\nsurface("inline")\nroot = Column([Pressable(children=[Text("Blocked tile")], onClick=Event("tile")), CheckBox("Local toggle", false), Pressable(children=[Text("Guide")], href="https://example.com/guide")])\n</a2ui>';
  const view = render(<ExpressEventContext value={send}><AssistantMarkdown text={card} streaming/></ExpressEventContext>);
  const tile = await view.findByText('Blocked tile', undefined, { timeout: 15000 });
  const pressable = tile.closest('[role="button"]');
  expect(pressable?.getAttribute('aria-disabled')).toBe('true');
  expect(pressable?.getAttribute('tabindex')).toBe('-1');
  fireEvent.click(pressable!);
  expect(send).not.toHaveBeenCalled();
  const toggle = view.getByRole('checkbox', { name: 'Local toggle' }) as HTMLInputElement;
  expect(toggle.checked).toBe(false);
  fireEvent.click(toggle);
  expect(toggle.checked).toBe(true);
  const guide = (await view.findByText('Guide')).closest('[role="button"]');
  expect(guide?.getAttribute('aria-disabled')).toBeNull();
  expect(guide?.getAttribute('tabindex')).toBe('0');
  view.rerender(<ExpressEventContext value={send}><AssistantMarkdown text={card}/></ExpressEventContext>);
  await waitFor(() => expect(pressable?.getAttribute('aria-disabled')).toBeNull());
  expect(pressable?.getAttribute('tabindex')).toBe('0');
}, 30000);

it('disables a playground pressable in a read-only transcript', async () => {
  const card = '<a2ui>\nsurface("inline")\nroot = Pressable(children=[Text("Read-only tile")], onClick=Event("tile"))\n</a2ui>';
  const view = render(<AssistantMarkdown text={card}/>);
  const tile = await view.findByText('Read-only tile', undefined, { timeout: 15000 });
  const pressable = tile.closest('[role="button"]');
  expect(pressable?.getAttribute('aria-disabled')).toBe('true');
  expect(pressable?.getAttribute('tabindex')).toBe('-1');
}, 30000);

it('explains an Express block that fails to compile instead of leaking it into prose', async () => {
  const source = '<a2ui>\nsurface("inline")\nroot = BarChart("Top stories", [{label: "A", value: 1}])\n</a2ui>';
  const view = render(<AssistantMarkdown text={`Before.\n\n${source}\n\nAfter.`}/>);
  const note = await view.findByRole('note', undefined, { timeout: 15000 });
  expect(note.textContent).toContain('This inline view couldn’t be displayed.');
  expect(note.querySelector('details')?.open).toBe(false);
  expect(note.textContent).toContain("missing required property 'data'");
  expect(note.querySelector('code')?.textContent).toBe(source);
  expect(view.container.textContent).toMatch(/Before\..*After\./s);
}, 20000);
