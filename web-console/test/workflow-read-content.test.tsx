import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import { translator } from '../src/locale/translation';
import { checklist } from '../src/app/workflows/document/checklist';
import { copyFragment, parseFragment, pasteFragment } from '../src/app/workflows/document/clipboard';
import { insertNode, renameNode } from '../src/app/workflows/document/commands';
import type { WorkflowDocument } from '../src/app/workflows/document/model';
import { blockReferences } from '../src/app/workflows/document/references';
import { chosenNode } from '../src/app/workflows/ui/editor/NodeChooser';
import { Palette } from '../src/app/workflows/ui/editor/Palette';
import { previewRowCount } from '../src/app/workflows/ui/editor/summary';
import { rootBlock } from './workflow-root';

afterEach(cleanup);

it('inserts Read Content on an edge with a zero cursor and a missing source', () => {
  let document: WorkflowDocument = { description: 'Read a page', block: rootBlock() };
  render(<Palette at={{ x: 0, y: 0 }} tools={[]} omit={[]} insertion onClose={() => {}}
    onChoose={choice => { document = insertNode(document, [], 0, choice.kind, 'page'); }} />);
  fireEvent.click(screen.getByRole('option', { name: 'Read Content' }));
  const page = document.block.nodes.page;
  expect(page).toEqual({ type: 'read_content', source: { type: 'reference', path: [] }, offset: { type: 'literal', value: 0 }, limit: 65536 });
  expect(document.block.edges).toEqual([{ from: 'start', to: 'page' }, { from: 'page', to: 'done' }]);
  expect(previewRowCount(page)).toBe(3);
  expect(checklist(document)).toMatchObject([{ node: 'page', messages: [{ field: 'source' }] }]);
  for (const locale of ['en', 'zh'] as const) {
    const tx = translator(locale), title = locale === 'en' ? 'Read Content' : '读取内容';
    expect(chosenNode(tx, document, [], 'page', { kind: 'read_content' }).title).toBe(title);
    expect(tx('common:workflow.kind.read_content')).toBe(title);
  }
});

function pages(): WorkflowDocument {
  const block = rootBlock();
  block.nodes.run = { type: 'tool', selector: { origin: 'builtin', name: 'bash' }, arguments: { type: 'object', fields: {} }, result: { type: 'json', schema: {
    type: 'object', properties: { stdout: { type: 'object', 'x-rustx-content-ref': true } },
  } } };
  block.nodes.first = { type: 'read_content', source: { type: 'literal', value: { type: 'inline', text: 'run.stdout' } }, offset: { type: 'literal', value: 0 }, limit: 1 };
  block.nodes.page = { type: 'read_content', source: { type: 'reference', path: ['run', 'stdout'] }, offset: { type: 'reference', path: ['first', 'next_offset'] }, limit: 32 };
  block.nodes.done = { type: 'return', outputs: [{ variable: 'data', value_selector: ['page', 'base64'] }] };
  block.edges = [{ from: 'start', to: 'run' }, { from: 'run', to: 'first' }, { from: 'first', to: 'page' }, { from: 'page', to: 'done' }];
  return { description: 'Paged content', block };
}

it('rewrites both inputs and downstream selectors, never paths inside literal text', () => {
  const original = pages();
  const renamed = renameNode(renameNode(renameNode(original, [], 'run', 'shell'), [], 'first', 'previous'), [], 'page', 'next');
  expect(renamed.block.nodes.next).toMatchObject({ source: { path: ['shell', 'stdout'] }, offset: { path: ['previous', 'next_offset'] } });
  expect(renamed.block.nodes.previous).toEqual(original.block.nodes.first);
  expect(renamed.block.nodes.done).toMatchObject({ outputs: [{ value_selector: ['next', 'base64'] }] });
  expect(renameNode(renameNode(renameNode(renamed, [], 'shell', 'run'), [], 'previous', 'first'), [], 'next', 'page')).toEqual(original);
});

it('round trips a self-contained selection and rejects external dependencies across scopes', () => {
  const document = pages();
  const fragment = parseFragment(copyFragment(document, 'origin', [], ['run', 'first', 'page', 'done']));
  const pasted = pasteFragment(document, 'other', [], fragment).document.block;
  expect(pasted.nodes.first_copy).toEqual(document.block.nodes.first);
  expect(pasted.nodes.page_copy).toEqual({ type: 'read_content', source: { type: 'reference', path: ['run_copy', 'stdout'] }, offset: { type: 'reference', path: ['first_copy', 'next_offset'] }, limit: 32 });
  expect(pasted.nodes.done_copy).toMatchObject({ outputs: [{ value_selector: ['page_copy', 'base64'] }] });
  const single = parseFragment(copyFragment(document, 'origin', [], ['page']));
  expect(blockReferences({ nodes: single.nodes })).toEqual([['run', 'stdout'], ['first', 'next_offset']]);
  expect(() => pasteFragment(document, 'other', [], single)).toThrow('cross_scope');
  expect(pasteFragment(document, 'origin', [], single).document.block.nodes.page_copy).toEqual(document.block.nodes.page);
});

it('checks the clipboard shape of both expressions and the required u32 limit', () => {
  const fragment = parseFragment(copyFragment(pages(), 'origin', [], ['page']));
  for (const patch of [{ source: null }, { offset: { type: 'reference', path: [1] } }, { limit: undefined }, { limit: -1 }, { limit: 2 ** 32 }, { extra: true }]) {
    const text = JSON.stringify({ ...fragment, nodes: { page: { ...fragment.nodes.page, ...patch } } });
    expect(() => parseFragment(text)).toThrow('invalid_fragment');
  }
});
