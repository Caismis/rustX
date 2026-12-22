import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createActor } from 'xstate';
import { workflowEditorMachine } from '../src/app/workflows/machines/editor';
import { workflowSurfaceMachine } from '../src/app/workflows/machines/surface';
import WorkflowEditor from '../src/app/workflows/ui/editor/WorkflowEditor';
import type { WorkflowScopePort } from '../src/app/workflows/port';
import type { BlockPath, WorkflowDocument } from '../src/app/workflows/document/model';
import { copyFragment, parseFragment, pasteFragment } from '../src/app/workflows/document/clipboard';
import { viewId } from '../src/app/workflows/ui/editor/selection';
import { insertNode, nodeTemplate } from '../src/app/workflows/document/commands';
import { rootBlock } from './workflow-root';
import { dataNodesDocument } from './workflow-data-document';
import { statusSource } from './workflow-fixtures';

beforeEach(() => {
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  vi.stubGlobal(
    'DOMMatrixReadOnly',
    class {
      m22 = 1;
    },
  );
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  localStorage.clear();
});
async function open(id: string, document: WorkflowDocument = dataNodesDocument(), overrides: Partial<Pick<WorkflowScopePort, 'analyze' | 'write'>> = {}, block: BlockPath = []) {
  const source = { ...statusSource(), document };
  const port: WorkflowScopePort = {
    endpoint: 'ws://127.0.0.1:1/',
    scope: { kind: 'user' },
    enable: () => new Promise(() => {}),
    toolCatalog: async () => ({ sources: [] }),
    modelChoices: () => new Promise(() => {}),
    analyze: async (id, _document, generation, query) => ({
      id,
      generation,
      query,
      target: { kind: 'user' },
      candidate_revision: `sha256:${'a'.repeat(64)}`,
      presentation: [],
      analysis: {
        incomplete: false,
        truncated: false,
        outputs: [],
        references: [
          {
            path: ['args', 'query'],
            schema: { type: 'string' },
            availability: 'available',
            compatibility: 'compatible',
          },
        ],
        ...(query?.reference?.[1] === 'numbers'
          ? {
              selected: {
                path: query.reference,
                schema: { type: 'array', items: { type: 'integer' } },
                availability: 'available' as const,
                compatibility: 'compatible' as const,
              },
            }
          : {}),
      },
    }),
    list: () => new Promise(() => {}),
    check: () => new Promise(() => {}),
    read: async (id) => ({ ...source, id, revision: 'sha256:base' }),
    write: () => new Promise(() => {}),
    ...overrides,
  };
  const surface = createActor(workflowSurfaceMachine, { input: { ports: () => port } }).start(),
    editor = createActor(workflowEditorMachine, {
      input: { port, target: { endpoint: port.endpoint, scope: port.scope, id: 'flow' } },
    }).start();
  await act(async () => {
    await Promise.resolve();
  });
  render(<WorkflowEditor surface={surface} editor={editor} scopeLabel="Global" />);
  const card = window.document.querySelector<HTMLElement>(`.react-flow__node[data-id='${viewId(block, 'node', id)}']`)!;
  act(() => card.focus());
  fireEvent.keyDown(card, { key: 'Enter' });
  return {
    editor,
    card,
    document: () => editor.getSnapshot().context.document!,
    panel: within(screen.getByRole('complementary', { name: 'Inspector' })),
  };
}

function wideDocument() {
  const document = dataNodesDocument();
  const nodes = document.block.nodes;
  const names = Array.from({ length: 32 }, (_, i) => `arg${i + 1}`);
  nodes.choose = { type: 'branch', cases: names.map(id => ({ id, condition: { type: 'boolean', value: { type: 'literal', value: false } } })) };
  nodes.triage = { type: 'agent', profile: 'reviewer', task: [{ type: 'literal', value: 'Choose' }], output: { type: 'text' },
    routes: names.map(id => ({ id, description: id })) };
  nodes.classify = { type: 'classifier', input: { type: 'reference', path: ['args', 'query'] }, model: { mode: 'session' },
    classes: names.map(id => ({ id, label: id, description: [{ type: 'literal', value: id }] })) };
  nodes.left = { type: 'template', variables: Object.fromEntries(names.map(name => [name, { type: 'reference' as const, path: ['args', 'query'] }])), template: '{{ arg32 }}' };
  nodes.merge = { type: 'aggregate', grouped: true, groups: names.map((name, index) => ({ name, output_type: 'string',
    variables: index ? [['args', name]] : names.map(key => ['args', key]) })) };
  if (nodes.repeat.type !== 'loop') throw Error('missing loop');
  nodes.repeat.body.nodes.save = { type: 'assigner', items: names.map(() => ({ variable: ['repeat', 'count'], operation: 'clear' })) };
  nodes.repeat.body.edges = [{ from: 'inner_start', to: 'save' }];
  return document;
}

it.each([
  ['choose', 'ELIF', 'cases'],
  ['triage', 'Add route', 'routes'],
  ['classify', 'Add class', 'classes'],
  ['left', 'Add input variable', 'variables'],
  ['merge', 'Add output group', 'groups'],
  ['save', 'Add variable', 'items'],
] as const)('loads, extends and pastes %s beyond 32 entries', async (id, name, field) => {
  const nested = id === 'save';
  const view = await open(id, wideDocument(), {}, nested ? [{ node: 'repeat' }] : []);
  fireEvent.click(view.panel.getByRole('button', { name }));
  const document = view.document();
  const root = nested ? 'repeat' : id;
  const fragment = parseFragment(copyFragment(document, 'flow', [], [root]));
  const pasted = pasteFragment(document, 'flow', [], fragment).document.block.nodes[`${root}_copy`];
  const node = pasted.type === 'loop' ? pasted.body.nodes.save : pasted;
  const entries = Reflect.get(node, field);
  expect(Object.keys(entries)).toHaveLength(33);
  if (node.type === 'assigner') expect(node.items[32].variable).toEqual(['repeat_copy', 'count']);
  else expect(pasted).toEqual(document.block.nodes[id]);
});

it('rejects a duplicate exit in the 33rd branch case on paste', () => {
  const document = wideDocument();
  const branch = document.block.nodes.choose;
  if (branch.type !== 'branch') throw Error('missing branch');
  branch.cases.push(branch.cases[0]);
  const source = copyFragment(document, 'flow', [], ['choose']);
  expect(() => parseFragment(source)).toThrow('invalid_fragment');
});

it('adds a 33rd aggregate source through the picker and preserves source order on paste', async () => {
  const view = await open('merge', wideDocument());
  fireEvent.click(view.panel.getByRole('button', { name: 'Add variable to arg1' }));
  const picker = await screen.findByRole('dialog', { name: 'Choose a variable' });
  fireEvent.click(await within(picker).findByRole('button', { name: /args \/ query/ }));
  const document = view.document();
  const fragment = parseFragment(copyFragment(document, 'flow', [], ['merge']));
  const pasted = pasteFragment(document, 'flow', [], fragment).document.block.nodes.merge_copy;
  if (pasted.type !== 'aggregate') throw Error('missing aggregate');
  expect(pasted.groups[0].variables).toEqual([...Array.from({ length: 32 }, (_, i) => ['args', `arg${i + 1}`]), ['args', 'query']]);
});

function pageDocument() {
  return insertNode({ description: 'Page a report', block: rootBlock() }, [], 0, 'read_content', 'page');
}

it('selects typed page inputs through distinct native consumers and saves the exact v103 document', async () => {
  const initial = pageDocument();
  const report = { type: 'object', 'x-rustx-content-ref': true }, cursor = { type: 'integer' };
  initial.block.input = { type: 'object', properties: { report, cursor }, required: ['report', 'cursor'], additionalProperties: false };
  const written: WorkflowDocument[] = [];
  const view = await open('page', initial, {
    analyze: async (id, _document, generation, query) => ({
      id, generation, query, target: { kind: 'user' }, candidate_revision: `sha256:${'b'.repeat(64)}`, presentation: [],
      analysis: { incomplete: false, truncated: false, outputs: [], references: [
        { path: ['args', 'report'], schema: report, availability: 'available', compatibility: query?.consumer.field.kind === 'transform_input' ? 'compatible' : 'incompatible' },
        { path: ['args', 'cursor'], schema: cursor, availability: 'available', compatibility: query?.consumer.field.kind === 'content_offset' ? 'compatible' : 'incompatible' },
      ] },
    }),
    write: async (id, _revision, edit) => {
      if (edit.operation !== 'replace') throw new Error('expected a whole document');
      const document: WorkflowDocument = JSON.parse(JSON.stringify(edit.document));
      written.push(document);
      const revision = 'sha256:saved';
      return { acknowledgement: { revision, configuration_revision: '1' }, reread: { status: 'observed', source: { ...statusSource(), id, revision, document } } };
    },
  });
  const choose = async (label: string, name: RegExp, excluded: RegExp) => {
    const field = within(view.panel.getByRole('group', { name: label }));
    fireEvent.click(field.getByRole('button', { name: 'Choose a variable' }));
    const picker = within(await screen.findByRole('dialog', { name: 'Choose a variable' }));
    const option = await picker.findByRole('button', { name });
    expect(picker.queryByRole('button', { name: excluded })).toBeNull();
    fireEvent.click(option);
  };
  await choose('Content source', /args \/ report/, /args \/ cursor/);
  fireEvent.click(within(view.panel.getByRole('group', { name: 'Byte offset' })).getByRole('button', { name: 'Reference' }));
  await choose('Byte offset', /args \/ cursor/, /args \/ report/);
  const limit = view.panel.getByRole('textbox', { name: 'Page size (bytes)' });
  for (const value of ['0', '65537', '1.5']) {
    fireEvent.change(limit, { target: { value } });
    fireEvent.blur(limit);
    expect(limit.getAttribute('aria-invalid')).toBe('true');
    expect(view.document().block.nodes.page).toMatchObject({ limit: 65536 });
  }
  fireEvent.change(limit, { target: { value: '1' } });
  fireEvent.blur(limit);
  const expected = { type: 'read_content', source: { type: 'reference', path: ['args', 'report'] }, offset: { type: 'reference', path: ['args', 'cursor'] }, limit: 1 };
  expect(view.document().block.nodes.page).toEqual(expected);
  const preview = view.card.querySelector('[data-node-preview]')!;
  expect(preview.children).toHaveLength(3);
  expect(preview.textContent).toContain('report');
  expect(preview.textContent).toContain('cursor');
  fireEvent.click(view.panel.getByRole('button', { name: 'Output variables' }));
  for (const key of ['base64', 'next_offset', 'bytes', 'eof']) expect(view.panel.getByText(key)).toBeTruthy();
  await act(async () => { view.editor.send({ type: 'SAVE' }); });
  expect(written).toEqual([{ ...initial, block: { ...initial.block, nodes: { ...initial.block.nodes, page: expected } } }]);
  expect(view.editor.getSnapshot().context.receipt?.confirmed).toBe(true);
  expect(view.editor.getSnapshot().context.base?.source.document).toEqual(written[0]);
});

it('edits tagged content literals and nonnegative offsets without exposing payloads on the card', async () => {
  const view = await open('page', pageDocument());
  const edit = (name: string, value: string) => {
    const field = view.panel.getByRole('textbox', { name });
    fireEvent.change(field, { target: { value } });
    fireEvent.blur(field);
    return field;
  };
  fireEvent.click(view.panel.getByRole('button', { name: 'Inline text' }));
  const text = '🌍\n{{args.report}}';
  edit('Inline text', text);
  for (const bad of ['-1', '1.5', '9007199254740992']) {
    expect(edit('Byte offset', bad).getAttribute('aria-invalid')).toBe('true');
    expect(view.document().block.nodes.page).toMatchObject({ offset: { type: 'literal', value: 0 } });
  }
  edit('Byte offset', '2');
  const inline = { type: 'read_content', source: { type: 'literal', value: { type: 'inline', text } }, offset: { type: 'literal', value: 2 }, limit: 65536 };
  expect(view.document().block.nodes.page).toEqual(inline);
  expect(view.card.textContent).toContain('Inline text');
  expect(view.card.textContent).not.toContain('🌍');
  fireEvent.click(view.panel.getByRole('button', { name: 'Artifact' }));
  fireEvent.click(screen.getByRole('button', { name: 'Undo' }));
  expect(view.document().block.nodes.page).toEqual(inline);
  fireEvent.click(screen.getByRole('button', { name: 'Redo' }));
  edit('Artifact ID', 'artifact_12');
  edit('Total bytes', '9007199254740991');
  edit('SHA-256 digest', 'a'.repeat(64));
  expect(view.document().block.nodes.page).toEqual({ ...inline, source: { type: 'literal', value: {
    type: 'artifact', artifact_id: 'artifact_12', bytes: Number.MAX_SAFE_INTEGER, sha256: 'a'.repeat(64),
  } } });
  expect(view.card.textContent).toContain('Artifact');
  expect(view.card.textContent).not.toContain('artifact_12');
});

it('starts aggregation without invented inputs or a fixed output type and infers from selection', async () => {
  const initial = nodeTemplate('aggregate');
  expect(initial).toEqual({ type: 'aggregate', grouped: false, groups: [{ name: 'Group1', variables: [] }] });
  const document = dataNodesDocument();
  document.block.nodes.merge = initial;
  const view = await open('merge', document);
  fireEvent.click(view.panel.getByRole('button', { name: 'Add variable to output' }));
  const picker = await screen.findByRole('dialog', { name: 'Choose a variable' });
  fireEvent.click(await within(picker).findByRole('button', { name: /args \/ query/ }));
  expect(view.document().block.nodes.merge).toMatchObject({
    groups: [{ output_type: 'string', variables: [['args', 'query']] }],
  });
  fireEvent.click(view.panel.getByRole('button', { name: 'Remove source 1' }));
  expect(view.document().block.nodes.merge).toEqual(initial);
});

it('toggles grouping and renames its real nested output references through Undo', async () => {
  const view = await open('merge');
  fireEvent.click(view.panel.getByRole('switch', { name: 'Aggregation groups' }));
  expect(view.document().block.nodes.done).toMatchObject({
    outputs: [{ value_selector: ['merge', 'Group1', 'output'] }, { value_selector: ['list', 'result'] }],
  });
  const name = view.panel.getByRole('textbox', { name: 'Output name' });
  fireEvent.change(name, { target: { value: 'answer' } });
  fireEvent.keyDown(name, { key: 'Enter' });
  expect(view.document().block.nodes.done).toMatchObject({
    outputs: [{ value_selector: ['merge', 'answer', 'output'] }, {}],
  });
  fireEvent.click(view.panel.getByRole('switch', { name: 'Aggregation groups' }));
  expect(view.document().block.nodes.done).toMatchObject({ outputs: [{ value_selector: ['merge', 'output'] }, {}] });
  fireEvent.click(screen.getByRole('button', { name: 'Undo' }));
  expect(view.document().block.nodes.merge).toMatchObject({ grouped: true, groups: [{ name: 'answer' }] });
  expect(view.document().block.nodes.done).toMatchObject({
    outputs: [{ value_selector: ['merge', 'answer', 'output'] }, {}],
  });
});

it('confirms loss of referenced groups and restores removed declarations and readers together', async () => {
  const document = dataNodesDocument();
  document.block.nodes.merge = {
    type: 'aggregate',
    grouped: true,
    groups: [
      {
        name: 'Group1',
        output_type: 'string',
        variables: [
          ['left', 'output'],
          ['right', 'output'],
        ],
      },
      {
        name: 'Group2',
        output_type: 'string',
        variables: [
          ['left', 'output'],
          ['right', 'output'],
        ],
      },
    ],
  };
  document.block.nodes.done = {
    type: 'return',
    outputs: [
      { variable: 'one', value_selector: ['merge', 'Group1', 'output'] },
      { variable: 'two', value_selector: ['merge', 'Group2', 'output'] },
    ],
  };
  const view = await open('merge', document);
  fireEvent.click(view.panel.getByRole('switch', { name: 'Aggregation groups' }));
  const dialog = within(screen.getByRole('dialog', { name: 'Remove referenced outputs?' }));
  expect(view.document().block.nodes.merge).toMatchObject({ grouped: true });
  fireEvent.click(dialog.getByRole('button', { name: 'Remove and clear references' }));
  expect(view.document().block.nodes.done).toMatchObject({
    outputs: [{ value_selector: ['merge', 'output'] }, { value_selector: [] }],
  });
  expect(view.document().block.nodes.merge).toMatchObject({
    grouped: false,
    groups: [{ name: 'Group1' }, { name: 'Group2' }],
  });
  fireEvent.click(screen.getByRole('button', { name: 'Undo' }));
  expect(view.document()).toEqual(document);
  fireEvent.click(view.panel.getByRole('button', { name: 'Remove output group Group2' }));
  fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  expect(view.document()).toEqual(document);
});

it('uses typed list operators, extraction, limit bounds and radio sorting', async () => {
  const view = await open('list');
  await act(async () => {
    await Promise.resolve();
  });
  fireEvent.click(view.panel.getByRole('switch', { name: 'Filter' }));
  const operator = view.panel.getByRole('combobox', { name: 'Operator' });
  fireEvent.click(operator);
  expect((await screen.findAllByRole('option')).map((option) => option.textContent)).toEqual(['=', '≠', '>', '≥', '<', '≤']);
  fireEvent.keyDown(document.activeElement ?? operator, { key: 'Escape' });
  expect(view.panel.queryByRole('combobox', { name: 'Value type' })).toBeNull();
  fireEvent.click(view.panel.getByRole('switch', { name: 'Extract by serial number' }));
  expect(view.document().block.nodes.list).toMatchObject({ extract: { type: 'literal', value: 1 } });
  fireEvent.click(view.panel.getByRole('switch', { name: 'Limit' }));
  const take = view.panel.getByRole('textbox', { name: 'Take first N items' });
  expect(view.document().block.nodes.list).toMatchObject({ limit: 10 });
  for (const limit of [0, 1, 20, 21, 4294967295]) {
    fireEvent.change(take, { target: { value: String(limit) } });
    fireEvent.blur(take);
    expect(view.document().block.nodes.list).toMatchObject({ limit });
  }
  fireEvent.click(view.panel.getByRole('switch', { name: 'Sort' }));
  fireEvent.click(view.panel.getByRole('radio', { name: 'Descending' }));
  expect(view.document().block.nodes.list).toMatchObject({ limit: 4294967295, sort: { order: 'desc' } });
  fireEvent.click(view.panel.getByRole('switch', { name: 'Limit' }));
  expect(view.document().block.nodes.list).not.toHaveProperty('limit');
  fireEvent.click(view.panel.getByRole('button', { name: 'Output variables' }));
  expect(view.panel.getByText('The first record, or null when the list is empty.')).toBeTruthy();
});
