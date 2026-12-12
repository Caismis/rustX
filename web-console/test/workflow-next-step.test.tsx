import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { useState } from 'react';
import { afterEach, expect, it, vi } from 'vitest';
import { rootBlock } from './workflow-root';
import { nodePresentation } from '../src/app/workflows/document/geometry';
import type { WorkflowDocument } from '../src/app/workflows/document/model';
import type { WorkflowToolSource } from '../../protocol/app-server/v89';
import { ToolCatalogReads } from '../src/client/tool-catalog';
import { NextStep } from '../src/app/workflows/ui/editor/NextStep';
import { ToolCatalogProvider } from '../src/app/workflows/ui/editor/toolCatalog';
import { Palette } from '../src/app/workflows/ui/editor/Palette';
import { insertNode } from '../src/app/workflows/document/commands';
import type { NodeChoice } from '../src/app/workflows/ui/editor/NodeChooser';

afterEach(cleanup);

it('inserts single-exit nodes on an edge and reserves routing nodes for ordinary creation', () => {
  const document: WorkflowDocument = { description: 'Insert on an existing edge', block: rootBlock() };
  let current = document;
  const onChoose = vi.fn((choice: NodeChoice) => { current = insertNode(document, [], 0, choice.kind, 'inserted'); });
  const ui = render(<Palette at={{ x: 0, y: 0 }} tools={[]} omit={[]} insertion onChoose={onChoose} onClose={vi.fn()} />);
  for (const name of ['Question Classifier', 'Branch', 'Human Input']) {
    expect(screen.queryByRole('option', { name })).toBeNull();
  }
  fireEvent.click(screen.getByRole('option', { name: 'Template' }));
  expect(current.block.edges).toEqual([{ from: 'start', to: 'inserted' }, { from: 'inserted', to: 'done' }]);
  expect(current.block.nodes.inserted.type).toBe('template');
  ui.rerender(<Palette at={{ x: 0, y: 0 }} tools={[]} omit={[]} onChoose={onChoose} onClose={vi.fn()} />);
  expect(screen.getByRole('option', { name: 'Question Classifier' })).toBeTruthy();
  expect(screen.getByRole('option', { name: 'Human Input' })).toBeTruthy();
});

it('keeps a dangling authored successor removable without hiding its valid sibling', () => {
  const initial: WorkflowDocument = { description: 'Repair an incomplete graph', block: rootBlock() };
  initial.block.edges!.push({ from: 'start', to: 'missing' });
  let current = initial;
  function Harness() {
    const [document, setDocument] = useState(initial);
    return <NextStep document={document} block={[]} tools={[]} onSelect={vi.fn()} edit={apply => setDocument(before => {
      current = apply(before); return current;
    })} />;
  }
  render(<Harness />);
  expect(screen.getByRole('button', { name: 'done' })).toBeTruthy();
  expect(screen.getByRole('button', { name: 'missing' })).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Disconnect missing' }));
  expect(screen.queryByRole('button', { name: 'missing' })).toBeNull();
  expect(screen.getByRole('button', { name: 'done' })).toBeTruthy();
  expect(current.block.edges).toEqual([{ from: 'start', to: 'done' }]);
});

it('adds a node per builtin Tool from the Tools tab, titled and described by that Tool, as Dify', () => {
  const read = { name: 'read', description: 'Read a file. Lines are numbered.', input_schema: { type: 'object', properties: {} }, result: { type: 'text' } } as const;
  let current: WorkflowDocument = { description: 'Read', block: rootBlock() };
  current.block.edges = [];
  function Harness() {
    const [document, setDocument] = useState(current);
    return <NextStep document={document} block={[]} tools={[read]} onSelect={vi.fn()} edit={apply => setDocument(before => { current = apply(before); return current; })} />;
  }
  render(<Harness />);
  // jsdom has no layout: the floating picker stays `visibility: hidden`, so
  // its rows are found by their text.
  fireEvent.click(screen.getByRole('button', { name: /Choose next node/ }));
  // The Nodes tab classifies kinds; Tools lists each builtin Tool.
  expect(screen.getByText('Logic')).toBeTruthy();
  expect(screen.queryByText('Tool')).toBeNull();
  fireEvent.click(screen.getByText('Tools'));
  expect(screen.getByText('Builtin tools')).toBeTruthy();
  fireEvent.change(screen.getByPlaceholderText('Search tools'), { target: { value: 'numbered' } });
  fireEvent.click(screen.getByText('read'));
  const [id, node] = Object.entries(current.block.nodes).find(([, node]) => node.type === 'tool')!;
  expect(node).toEqual({ type: 'tool', selector: { origin: 'builtin', name: 'read' }, arguments: { type: 'object', fields: {} }, result: { type: 'text' } });
  expect(nodePresentation(current, [], id)).toMatchObject({ title: 'read', description: 'Read a file.' });
  expect(current.block.edges).toEqual([{ from: 'start', to: id }]);
});

it('lists each MCP server and Python package of the scope as a provider of its Tools, as Dify', async () => {
  const sources: WorkflowToolSource[] = [
    { source_id: 'github', kind: 'mcp', scope: 'user', state: 'listed', tools: [{ name: 'search_issues', description: 'Search issues.', input_schema: { type: 'object', properties: {} },
      result: { type: 'json', schema: { type: 'object', properties: { total: { type: 'integer' } }, required: ['total'], additionalProperties: false } } }] },
    { source_id: 'python:report-kit', kind: 'python', scope: 'workspace', state: 'preparation_failed', tools: [] },
  ];
  // The scope's sources come first, unlisted; each is then listed alone.
  const toolCatalog = vi.fn(async (source?: string) => ({ sources: source === undefined
    ? sources.map(item => ({ ...item, state: item.state === 'listed' ? 'pending' as const : item.state, tools: [] }))
    : sources.filter(item => item.source_id === source) }));
  const reads = new ToolCatalogReads();
  const catalog = reads.scope('workspace', toolCatalog);
  let current: WorkflowDocument = { description: 'Search', block: rootBlock() };
  current.block.edges = [];
  function Harness() {
    const [document, setDocument] = useState(current);
    return <ToolCatalogProvider catalog={catalog}><NextStep document={document} block={[]} tools={[]} onSelect={vi.fn()} edit={apply => setDocument(before => { current = apply(before); return current; })} /></ToolCatalogProvider>;
  }
  render(<Harness />);
  fireEvent.click(screen.getByRole('button', { name: /Choose next node/ }));
  // The Tools tab reads unlisted registrations. Opening a source lists only that source.
  expect(toolCatalog).not.toHaveBeenCalled();
  fireEvent.click(screen.getByText('Tools'));
  expect(await screen.findByText('github')).toBeTruthy();
  expect(toolCatalog.mock.calls.map(([source]) => source)).toEqual([undefined]);
  expect(screen.getByText('report-kit')).toBeTruthy();
  expect(screen.getByText('Environment not prepared')).toBeTruthy();
  expect(screen.getByText('Workspace')).toBeTruthy();
  expect(screen.queryByText('search_issues')).toBeNull();
  fireEvent.click(screen.getByText('github'));
  fireEvent.click(await screen.findByText('search_issues'));
  expect(toolCatalog.mock.calls.map(([source]) => source)).toEqual([undefined, 'github']);
  const [id, node] = Object.entries(current.block.nodes).find(([, node]) => node.type === 'tool')!;
  expect(node).toEqual({ type: 'tool', selector: { origin: 'source', source_id: 'github', name: 'search_issues' }, arguments: { type: 'object', fields: {} }, result: sources[0].tools[0].result });
  expect(nodePresentation(current, [], id)).toMatchObject({ title: 'search_issues', description: 'Search issues.' });
});
