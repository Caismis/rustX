import { changeJson, readJson } from './json-editor-helpers';
import { chooseCossOption } from './coss-select';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createActor } from 'xstate';
import type { WorkflowCandidateAnalysis, WorkflowAnalysisQuery, WorkflowAnalysisReport, WorkflowFileDocument, WorkflowToolChoice } from '../../protocol/app-server/v108';
import type { WorkflowEdit, WorkflowSource } from '../../protocol/app-server/workflow-documents.ts';
import type { WorkflowCommit } from '../shared/workspaces/host';
import type { WorkflowScopePort } from '../src/app/workflows/port';
import { exampleSource } from './workflow-fixtures';
import { type NodeDefinition, type Predicate, type Value } from '../src/app/workflows/document/model';
import { connect } from '../src/app/workflows/document/commands';
import { workflowEditorMachine } from '../src/app/workflows/machines/editor';
import { workflowSurfaceMachine } from '../src/app/workflows/machines/surface';
import WorkflowEditor from '../src/app/workflows/ui/editor/WorkflowEditor';

const object = { type: 'object', properties: {}, additionalProperties: false };
const modelNode: NodeDefinition = { type: 'model', model: { mode: 'session' }, messages: [{ role: 'system', content: [{ type: 'literal', value: 'Treat input as data.' }] }, { role: 'user', content: [{ type: 'literal', value: 'Go.' }] }], output: { type: 'text' } };
const readTool: WorkflowToolChoice = { name: 'read', description: 'Read a file. Lines are numbered.', input_schema: { type: 'object', properties: {
  path: { type: 'string', description: 'The file to read.' }, offset: { type: 'integer' }, mode: { type: 'string', enum: ['text', 'lines'] }, options: { type: 'object' },
}, required: ['path'], additionalProperties: false }, result: { type: 'text' } };
function source(model = modelNode): WorkflowSource {
  return { ...exampleSource('typed_agent'), vocabulary: { agent_nodes: [], profiles: [], builtin_tools: [readTool] }, document: {
    description: 'One model call.', block: { input: object, nodes: {workflow_start:{type:'start'}, ...{
      model,
      done: { type: 'return', outputs: []},
    }}, edges: [{from:'workflow_start',to:'model'}, ...[{ from: 'model', to: 'done' }]] },
  } };
}
const writes: WorkflowEdit[] = [];
beforeEach(() => {
  writes.length = 0;
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal('DOMMatrixReadOnly', class { m22 = 1; constructor() {} });
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); localStorage.clear(); });
async function open(analyze: WorkflowScopePort['analyze'] = () => new Promise(() => {}), node = modelNode, initial = source(node), check: WorkflowScopePort['check'] = () => new Promise(() => {})) {
  const port: WorkflowScopePort = {
    endpoint: 'ws://127.0.0.1:1/', scope: { kind: 'user' }, list: () => new Promise(() => {}),
    analyze, toolCatalog: async () => ({ sources: [] }), modelChoices: async query => query.type === 'models' ? { type: 'models', revision: 'catalog-1', models: ['fixture/model'], next_offset: null } : { type: 'profiles', revision: 'catalog-1', model: query.model, profiles: ['low'], next_offset: null },
    read: async id => ({ ...initial, id, revision: 'sha256:base' }), check,
    write: (_id, _revision, edit) => { writes.push(edit); return new Promise<WorkflowCommit>(() => {}); },
  };
  const surface = createActor(workflowSurfaceMachine, { input: { ports: () => port } }).start();
  const actor = createActor(workflowEditorMachine, { input: { port, target: { endpoint: port.endpoint, scope: port.scope, id: 'model_flow' } } }).start();
  await act(async () => { await Promise.resolve(); });
  render(<WorkflowEditor surface={surface} editor={actor} scopeLabel="Global" />);
  select(node.type === 'review' ? 'Human Input node model' : node.type === 'return' ? 'Output node model' : `${node.type[0].toUpperCase()}${node.type.slice(1)} node model`);
  return actor;
}
function select(label: string) {
  const node = document.querySelector<HTMLElement>(`.react-flow__node[aria-label="${label}"]`)!;
  act(() => node.focus()); fireEvent.keyDown(node, { key: 'Enter' });
}
const inspector = () => within(screen.getByRole('complementary', { name: 'Inspector' }));
const save = () => fireEvent.keyDown(document.activeElement ?? document.body, { key: 's', ctrlKey: true });

function controlledAnalysis() {
  const requests: { id: string; generation: string; query?: WorkflowAnalysisQuery; resolve: (report: WorkflowAnalysisReport) => void; reject: (error: Error) => void }[] = [];
  const analyze: WorkflowScopePort['analyze'] = (id, _document, generation, query) => new Promise((resolve, reject) => requests.push({ id, generation, query, resolve, reject }));
  const complete = (analysis: Partial<WorkflowCandidateAnalysis>) => {
    const request = requests.at(-1)!;
    request.resolve({ target: { kind: 'user' }, id: request.id, generation: request.generation, query: request.query ?? null,
      candidate_revision: `sha256:${'a'.repeat(64)}`, presentation: [],
      analysis: { outputs: [], references: [], selected: null, diagnostic: null, incomplete: false, truncated: false, ...analysis } });
  };
  return { analyze, requests, complete };
}

it('adds a 33rd Model message without losing the existing prompt', async () => {
  const messages = [modelNode.messages[0], ...Array.from({ length: 31 }, () => structuredClone(modelNode.messages[1]))];
  const actor = await open(undefined, { ...modelNode, messages });
  fireEvent.click(inspector().getByRole('button', { name: 'Add message' }));
  expect(actor.getSnapshot().context.document!.block.nodes.model).toMatchObject({ messages: [...messages, { role: 'assistant', content: [] }] });
});

it('validates exact seconds in a Human Input draft and preserves them when editing an action', async () => {
  const actor = await open(undefined, { type: 'review', actions: [{ id: 'yes', title: 'Yes' }], content: [], timeout_seconds: '120' });
  const timeout = inspector().getByRole('textbox', { name: 'Review timeout (seconds)' }) as HTMLInputElement;
  expect(timeout.value).toBe('120');
  const node = () => actor.getSnapshot().context.document!.block.nodes.model;
  for (const value of ['0.001', '0.5', '1.001', '86400']) {
    fireEvent.change(timeout, { target: { value } }); fireEvent.blur(timeout);
    expect(node()).toMatchObject({ timeout_seconds: value });
  }
  for (const value of ['0.0001', '86400.001', '-1', '0', '']) {
    fireEvent.change(timeout, { target: { value } }); fireEvent.blur(timeout);
    expect(timeout.getAttribute('aria-invalid')).toBe('true');
    expect(node()).toMatchObject({ timeout_seconds: '86400' });
  }
  fireEvent.change(timeout, { target: { value: '0.500' } }); fireEvent.blur(timeout);
  const action = inspector().getByRole('textbox', { name: 'Button text' });
  fireEvent.change(action, { target: { value: 'Proceed' } }); fireEvent.blur(action);
  expect(node()).toMatchObject({ timeout_seconds: '0.5', actions: [{ title: 'Proceed' }] });
});

describe('native candidate analysis presentation', () => {
  it('disables native array-construction mismatches while retaining broader element choices', async () => {
    const native = controlledAnalysis(), editor = await open(native.analyze);
    const left = { type: 'object', properties: { left: { type: 'string' } }, required: ['left'], additionalProperties: false };
    const right = { type: 'object', properties: { right: { type: 'string' } }, required: ['right'], additionalProperties: false };
    const input = { type: 'object', properties: { a: left, b: right, open: { type: 'object' } }, required: ['a', 'b', 'open'], additionalProperties: false };
    const ref = { type: 'reference' as const, path: ['args', 'a'] };
    const tool: NodeDefinition = { type: 'tool', selector: { origin: 'builtin', name: 'unlisted' }, result: { type: 'text' }, arguments: { type: 'object', fields: { values: { type: 'array', items: [ref, ref] } } } };
    act(() => editor.send({ type: 'EDIT', apply: document => ({ ...document, block: { ...document.block, input, nodes: { ...document.block.nodes, pick: tool } } }) }));
    select('Tool node pick');
    fireEvent.click(inspector().getAllByRole('button', { name: 'Choose a variable' })[1]);
    expect(native.requests.at(-1)?.query?.consumer).toEqual({ address: { block: [], node: 'pick' }, field: { kind: 'arguments' }, path: [{ kind: 'field', key: 'values' }, { kind: 'item', index: 1 }] });
    await act(async () => native.complete({ references: [
      { producer: null, path: ['args', 'a'], schema: left, availability: 'available', compatibility: 'compatible', diagnostic: null },
      { producer: null, path: ['args', 'b'], schema: right, availability: 'available', compatibility: 'incompatible', diagnostic: 'constructed array element contracts are incompatible' },
      { producer: null, path: ['args', 'open'], schema: { type: 'object' }, availability: 'available', compatibility: 'compatible', diagnostic: null },
    ] }));
    const incompatible = inspector().getByRole('button', { name: /^args \/ b ·/ }) as HTMLButtonElement;
    expect(incompatible.disabled).toBe(true); expect(incompatible.title).toContain('constructed array');
    const broader = inspector().getByRole('button', { name: /^args \/ open ·/ }) as HTMLButtonElement;
    expect(broader.disabled).toBe(false); fireEvent.click(broader);
    expect(editor.getSnapshot().context.document!.block.nodes.pick).toMatchObject({ arguments: { fields: { values: { items: [ref, { type: 'reference', path: ['args', 'open'] }] } } } });
  });

  const equalities = (['equal', 'not_equal'] as const).flatMap(operator => (['left', 'right'] as const).map(side => ({ operator, side })));
  it.each(equalities)('disables an incompatible $operator $side operand while preserving a truly unknown type relation', async ({ operator, side }) => {
    const native = controlledAnalysis(), editor = await open(native.analyze);
    const count = { type: 'reference' as const, path: ['args', 'count'] }, unfinished = { type: 'reference' as const, path: ['unfinished'] };
    const predicate: Predicate = { type: operator, left: side === 'left' ? count : unfinished, right: side === 'right' ? count : unfinished };
    const schema = { type: 'object', properties: { count: { type: 'integer' }, text: { type: 'string' } }, required: ['count', 'text'], additionalProperties: false };
    const node: NodeDefinition = { type: 'branch', cases: [{ id: 'true', condition: predicate }] };
    act(() => editor.send({ type: 'EDIT', apply: document => ({ ...document, block: { ...document.block, input: schema, nodes: { ...document.block.nodes, model: node }, edges: (['true', 'false'] as const).map(port => ({ from: 'model', to: 'done', port })) } }) }));
    fireEvent.click(inspector().getByRole('button', { name: 'Advanced conditions' }));
    fireEvent.click(inspector().getAllByRole('button', { name: 'Choose a variable' })[side === 'left' ? 0 : 1]);
    expect(native.requests.at(-1)?.query?.consumer).toEqual({ address: { block: [], node: 'model' }, field: { kind: 'condition', case_id: 'true' }, path: [{ kind: side }] });
    await act(async () => native.complete({ references: [
      { producer: null, path: ['args', 'count'], schema: { type: 'integer' }, availability: 'available', compatibility: 'incompatible', diagnostic: 'equality requires matching boolean/string/null types' },
      { producer: null, path: ['args', 'text'], schema: { type: 'string' }, availability: 'available', compatibility: 'unknown', diagnostic: null },
    ] }));
    const numeric = inspector().getByRole('button', { name: /^args \/ count ·/ }) as HTMLButtonElement;
    expect(numeric.disabled).toBe(true);
    const text = inspector().getByRole('button', { name: /^args \/ text ·/ }) as HTMLButtonElement;
    expect(text.disabled).toBe(false); expect(text.textContent).toContain('Compatibility unknown');
    fireEvent.click(text);
    const current = editor.getSnapshot().context.document!.block.nodes.model;
    if (current.type !== 'branch') throw new Error('Predicate owner');
    expect(current.cases[0].condition).toMatchObject({ type: operator, [side]: { type: 'reference', path: ['args', 'text'] } });
  });

  it('hides self, later and sibling scope violations while preserving a pending upstream selection', async () => {
    const native = controlledAnalysis();
    const editor = await open(native.analyze);
    const user = within(inspector().getByRole('region', { name: 'USER' }));
    fireEvent.click(user.getByRole('button', { name: 'Insert variable' }));
    await act(async () => { await Promise.resolve(); });
    const references: WorkflowCandidateAnalysis['references'] = ['model', 'later', 'branch_only'].map(node => ({
      producer: { block: [], node }, path: [node], schema: null, availability: 'unavailable', compatibility: 'unknown', diagnostic: 'not in the entry scope',
    }));
    references.push({ producer: { block: [], node: 'upstream' }, path: ['upstream'], schema: null, availability: 'pending', compatibility: 'unknown', diagnostic: 'output contract incomplete' });
    await act(async () => native.complete({ references, incomplete: true }));
    for (const node of ['model', 'later', 'branch_only']) {
      expect(screen.queryByRole('button', { name: new RegExp(`^${node} ·`) })).toBeNull();
    }
    expect(editor.getSnapshot().context.document!.block.nodes.model).toMatchObject({ messages: [{ role: 'system' }, { role: 'user', content: [{ type: 'literal', value: 'Go.' }] }] });
    const pending = screen.getByRole('button', { name: /^upstream ·/ }) as HTMLButtonElement;
    expect(pending.disabled).toBe(false);
    fireEvent.click(pending);
    await act(async () => { await Promise.resolve(); });
    expect(editor.getSnapshot().context.document!.block.nodes.model).toMatchObject({ messages: [{ role: 'system' }, { role: 'user', content: [{ type: 'literal', value: 'Go.' }, { type: 'reference', path: ['upstream'] }] }] });
    expect(user.getByRole('button', { name: 'Choose a variable' }).getAttribute('aria-expanded')).toBe('false');
  });

  it('disables incompatible scalar/array Tool roots while an object with unknown full contract stays selectable', async () => {
    const native = controlledAnalysis();
    const editor = await open(native.analyze);
    const schemas = { string_root: { type: 'string' }, array_root: { type: 'array', items: { type: 'string' } }, object_root: object };
    act(() => editor.send({ type: 'EDIT', apply: document => ({ ...document, block: { ...document.block,  nodes: {workflow_start:{type:'start'}, ...{
      ...document.block.nodes,
      ...Object.fromEntries(Object.entries(schemas).map(([id, schema]) => [id, { type: 'tool' as const, selector: { origin: 'builtin' as const, name: 'read' }, arguments: { type: 'reference' as const, path: ['args'] }, result: { type: 'json' as const, schema } }])),
      model: { type: 'tool', selector: { origin: 'builtin', name: 'read' }, arguments: { type: 'reference', path: ['args'] }, result: { type: 'text' } },
    }}, edges: [{from:'workflow_start',to:'string_root'}, ...[{ from: 'string_root', to: 'array_root' }, { from: 'array_root', to: 'object_root' }, { from: 'object_root', to: 'model' }, { from: 'model', to: 'done' }]] } }) }));
    fireEvent.click(inspector().getByRole('button', { name: 'Choose a variable' }));
    expect(native.requests.at(-1)?.query?.consumer).toEqual({ address: { block: [], node: 'model' }, field: { kind: 'arguments' }, path: [] });
    const references: WorkflowCandidateAnalysis['references'] = Object.entries(schemas).map(([node, schema]) => ({ producer: { block: [], node }, path: [node], schema, availability: 'available', compatibility: node === 'object_root' ? 'unknown' : 'incompatible', diagnostic: null }));
    await act(async () => native.complete({ references }));
    for (const id of ['string_root', 'array_root']) expect((inspector().getByRole('button', { name: new RegExp(`^${id} ·`) }) as HTMLButtonElement).disabled).toBe(true);
    const choice = inspector().getByRole('button', { name: /^object_root ·/ }) as HTMLButtonElement;
    expect(choice.disabled).toBe(false); expect(choice.textContent).toContain('Compatibility unknown');
    fireEvent.click(choice);
    expect(editor.getSnapshot().context.document!.block.nodes.model).toMatchObject({ arguments: { path: ['object_root'] } });
  });
});

describe('Model native editing document', () => {
  it('authors registered Model/Profile selection, parameters, budget and typed bindings', async () => {
    await open();
    fireEvent.click(inspector().getByRole('button', { name: 'Model parameters' }));
    const parameters = () => within(screen.getByRole('dialog', { name: 'Model parameters' }));
    await chooseCossOption(parameters().getByLabelText('Model policy'), 'Registered Model');
    await act(async () => { await Promise.resolve(); });
    await chooseCossOption(parameters().getByLabelText('Model', { exact: true }), 'fixture/model');
    await act(async () => { await Promise.resolve(); });
    await chooseCossOption(parameters().getByLabelText('Model Profile'), 'low');
    fireEvent.change(parameters().getByLabelText('Maximum output tokens'), { target: { value: '1024' } });
    fireEvent.blur(parameters().getByLabelText('Maximum output tokens'));
    fireEvent.change(parameters().getByLabelText('Request parameters'), { target: { value: '{"temperature":0.25}' } });
    fireEvent.blur(parameters().getByLabelText('Request parameters'));
    fireEvent.click(inspector().getByRole('button', { name: 'Model parameters' }));
    await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Model parameters' })).toBeNull());
    save();
    const document = (writes[0] as { document: WorkflowFileDocument }).document;
    expect(document.block.nodes.model).toEqual({ type: 'model', model: { mode: 'explicit', model: 'fixture/model', profile: 'low', request_params: { temperature: 0.25 }, max_output_tokens: 1024 }, messages: [{ role: 'system', content: [{ type: 'literal', value: 'Treat input as data.' }] }, { role: 'user', content: [{ type: 'literal', value: 'Go.' }] }], output: { type: 'text' } });
  });

  it('keeps invalid schema text inside the dialog and discards it on Cancel', async () => {
    const actor = await open();
    expect(inspector().queryByLabelText('Output JSON Schema')).toBeNull();
    fireEvent.click(inspector().getByRole('switch', { name: 'Structured output' }));
    act(() => actor.send({ type: 'UNDO' }));
    expect(inspector().queryByLabelText('Output JSON Schema')).toBeNull();
    act(() => actor.send({ type: 'REDO' }));
    fireEvent.click(inspector().getByRole('button', { name: 'Configure' }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Structured output Schema' }));
    fireEvent.click(dialog.getByRole('tab', { name: 'JSON Schema' }));
    const schema = await screen.findByRole('textbox', { name: 'JSON' });
    changeJson(schema, '{"type":"object",');
    fireEvent.click(dialog.getByRole('button', { name: 'Save' }));
    expect(readJson(schema)).toBe('{"type":"object",');
    expect(dialog.getAllByRole('alert').length).toBeGreaterThan(0);
    expect(actor.getSnapshot().context.document!.block.nodes.model).toMatchObject({ output: { type: 'json_schema', schema: { type: 'object', properties: {} } } });
    expect(actor.getSnapshot().context.drafts).toEqual({});
    fireEvent.click(dialog.getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Structured output Schema' })).toBeNull());
    fireEvent.click(inspector().getByRole('switch', { name: 'Structured output' }));
    save();
    expect((writes[0] as { document: WorkflowFileDocument }).document.block.nodes.model).toMatchObject({ output: { type: 'text' } });
  });

  it('preserves imported enum strings containing commas when editing a description', async () => {
    await open(undefined, { ...modelNode, output: { type: 'json_schema', schema: { type: 'object', properties: { status: { type: 'string', enum: ['low, review', 'high'] } }, required: ['status'], additionalProperties: false } } });
    fireEvent.click(inspector().getByRole('button', { name: 'Configure' }));
    const dialog = within(await screen.findByRole('dialog', { name: 'Structured output Schema' }));
    fireEvent.click(dialog.getByRole('button', { name: 'Edit field status' }));
    fireEvent.change(dialog.getByRole('textbox', { name: 'Model-facing description' }), { target: { value: 'Classify the result.' } });
    fireEvent.click(dialog.getByRole('button', { name: /^Confirm/ }));
    fireEvent.click(dialog.getByRole('tab', { name: 'JSON Schema' }));
    const code = await screen.findByRole('textbox', { name: 'JSON' });
    expect(JSON.parse(readJson(code)).properties.status).toEqual({ type: 'string', enum: ['low, review', 'high'], description: 'Classify the result.' });
  });

  it('rechecks a missing role while retaining the selected node and unsaved changes', async () => {
    const agent: NodeDefinition = { type: 'agent', profile: 'reviewer', task: [{ type: 'literal', value: 'Review' }], output: { type: 'text' } };
    let profiles: string[] = [];
    const actor = await open(undefined, agent, source(agent), async () => ({
      profiles, agent_nodes: [], structure: { status: 'valid', outputs: {} }, dependencies: { status: 'not_checked' },
    }));
    const trigger = inspector().getByRole('button', { name: 'Agent profile' });
    expect(trigger.textContent).toBe('reviewer');
    expect(trigger.getAttribute('aria-invalid')).toBe('true');
    fireEvent.click(inspector().getByRole('switch', { name: 'Structured output' }));
    const draft = actor.getSnapshot().context.document;
    for (profiles of [['renamed'], ['reviewer']]) {
      fireEvent.click(screen.getByRole('button', { name: 'More file actions' }));
      await act(async () => fireEvent.click(screen.getByRole('menuitem', { name: 'Recheck dependencies' })));
      expect(inspector().getByRole('button', { name: 'Agent profile' })).toBe(trigger);
      expect(trigger.hasAttribute('aria-invalid')).toBe(!profiles.includes('reviewer'));
      expect(actor.getSnapshot().context.document).toBe(draft);
    }
    expect(writes).toHaveLength(0);
  });

  it('warns when Review cannot reach the timeout branch before workflow expiry', async () => {
    await open(undefined, { type: 'review', content: [{ type: 'literal', value: 'Approve?' }], actions: [{ id: 'approve', title: 'Approve' }], timeout_seconds: '3600' });
    expect(inspector().getByText(/workflow will expire/)).toBeTruthy();
    const timeout = inspector().getByRole('textbox', { name: 'Review timeout (seconds)' });
    fireEvent.change(timeout, { target: { value: '3599.999' } }); fireEvent.blur(timeout);
    expect(inspector().queryByText(/workflow will expire/)).toBeNull();
  });

  it('writes an Agent task in the prompt editor, its variables as tokens, and lists the scope\'s profiles', async () => {
    const agent: NodeDefinition = { type: 'agent', task: [{ type: 'literal', value: 'Review ' }, { type: 'reference', path: ['args'] }], output: { type: 'text' } };
    const actor = await open(undefined, agent);
    const task = inspector().getByRole('textbox', { name: 'Task' });
    expect(task.textContent).toContain('Review ');
    expect(within(task).getByRole('button', { name: 'Choose a variable' }).textContent).toContain('Output');
    const trigger = inspector().getByRole('button', { name: 'Agent profile' });
    expect(trigger.hasAttribute('aria-invalid')).toBe(false);
    expect(trigger.textContent).toContain('Default · general-purpose');
    await act(async () => fireEvent.click(trigger));
    expect((await screen.findByRole('menuitemradio', { name: 'Default · general-purpose' })).getAttribute('aria-checked')).toBe('true');
    fireEvent.keyDown(document.activeElement ?? document.body, { key: 'Escape' });
    const outputs = within(inspector().getByRole('region', { name: 'Output variables' }));
    const toggle = outputs.getByRole('button', { name: 'Output variables' });
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    fireEvent.click(toggle);
    expect(outputs.getByText('text')).toBeTruthy();
    expect(outputs.queryByRole('button', { name: 'Configure' })).toBeNull();
    await act(async () => fireEvent.click(outputs.getByRole('switch', { name: 'Structured output' })));
    expect(actor.getSnapshot().context.document!.block.nodes.model).not.toHaveProperty('profile');
    expect(actor.getSnapshot().context.document!.block.nodes.model).toMatchObject({ output: { type: 'json_schema', schema: { type: 'object', properties: {} } } });
    expect(outputs.queryByText('text')).toBeNull();
    expect(outputs.getByText('Structured output is not configured')).toBeTruthy();
    expect(inspector().queryByText('Input bindings')).toBeNull();
    expect(inspector().queryByText('Invocation override')).toBeNull();
    await act(async () => fireEvent.click(outputs.getByRole('button', { name: 'Configure' })));
    expect(await screen.findByRole('dialog')).toBeTruthy();
  });

  it('routes an Agent as Dify: each route is a card exit, renamed with its connections, and errors take a fail branch', async () => {
    const agent: NodeDefinition = { type: 'agent', profile: 'reviewer', task: [{ type: 'literal', value: 'Triage.' }], output: { type: 'text' } };
    const actor = await open(undefined, agent);
    const routes = within(inspector().getByRole('region', { name: 'Output routes' }));
    await act(async () => fireEvent.click(routes.getByRole('switch', { name: 'Output routes' })));
    const triage = () => actor.getSnapshot().context.document!.block.nodes.model;
    expect(triage()).toMatchObject({ routes: [{ id: 'route_1', description: '' }, { id: 'route_2', description: '' }] });
    expect(actor.getSnapshot().context.document!.block.edges!.filter(edge => edge.from === 'model')).toEqual([]);
    const card = document.querySelector<HTMLElement>('.react-flow__node[aria-label="Agent node model"]')!;
    expect(within(card).getByText('route_1')).toBeTruthy();
    expect(card.querySelector('[data-handleid="route_2"]')).toBeTruthy();
    const id = routes.getAllByRole('textbox', { name: 'Route ID' })[0];
    fireEvent.change(id, { target: { value: 'approve' } });
    await act(async () => fireEvent.blur(id));
    expect(triage()).toMatchObject({ routes: [{ id: 'approve' }, { id: 'route_2' }] });
    fireEvent.click(inspector().getByRole('button', { name: 'Output variables' }));
    fireEvent.click(inspector().getByRole('button', { name: 'Error handling' }));
    expect(within(inspector().getByRole('region', { name: 'Output variables' })).getByText('switch')).toBeTruthy();
    await act(async () => fireEvent.click(inspector().getByRole('button', { name: 'Error handling strategy' })));
    await act(async () => fireEvent.click(await screen.findByRole('menuitem', { name: /^Fail branch/ })));
    expect(triage()).toMatchObject({ on_error: { type: 'fail_branch' } });
    expect(card.querySelector('[data-handleid="fail"]')).toBeTruthy();
    await act(async () => fireEvent.click(inspector().getByRole('button', { name: 'Error handling strategy' })));
    await act(async () => fireEvent.click(await screen.findByRole('menuitem', { name: /^Default value/ })));
    expect(triage()).toMatchObject({ on_error: { type: 'default_value', value: { text: '', switch: 'approve' } } });
  });

  it('forms a builtin Tool\'s parameters as Dify: text with variables, a {x} or constant switch, and absent unset fields', async () => {
    const tool: NodeDefinition = { type: 'tool', selector: { origin: 'builtin', name: 'read' }, arguments: { type: 'object', fields: {} }, result: { type: 'text' } };
    const actor = await open(undefined, tool);
    const read = () => actor.getSnapshot().context.document!.block.nodes.model;
    const inputs = within(inspector().getByRole('region', { name: 'Input variables' }));
    expect(inputs.getByText('The file to read.')).toBeTruthy();
    expect(inputs.getByLabelText('Required')).toBeTruthy();
    expect(inspector().getByRole('combobox', { name: 'Tool origin' }).textContent).toContain('Builtin');
    const path = inputs.getByRole('textbox', { name: 'path' });
    expect(path.closest('[aria-invalid="true"]')).toBeTruthy();
    fireEvent.change(inputs.getByRole('textbox', { name: 'offset' }), { target: { value: '12' } });
    fireEvent.blur(inputs.getByRole('textbox', { name: 'offset' }));
    expect(read()).toMatchObject({ arguments: { type: 'object', fields: { offset: { type: 'literal', value: 12 } } } });
    await chooseCossOption(inputs.getByRole('combobox', { name: 'mode' }), 'lines');
    expect(read()).toMatchObject({ arguments: { fields: { mode: { type: 'literal', value: 'lines' } } } });
    // The {x} side binds the whole parameter to a variable; ✎ clears it.
    const offset = inputs.getAllByRole('radiogroup', { name: 'Value kind' })[0];
    await act(async () => fireEvent.click(within(offset).getByRole('radio', { name: 'Variable' })));
    expect(read()).toMatchObject({ arguments: { fields: { offset: { type: 'reference', path: [] } } } });
    await act(async () => fireEvent.click(within(offset).getByRole('radio', { name: 'Constant' })));
    expect((read() as Extract<NodeDefinition, { type: 'tool' }>).arguments).toEqual({ type: 'object', fields: { mode: { type: 'literal', value: 'lines' } } });
    fireEvent.change(inputs.getByRole('textbox', { name: 'offset' }), { target: { value: '' } });
    const outputs = within(inspector().getByRole('region', { name: 'Output variables' }));
    expect(outputs.queryByText('text')).toBeNull();
    await act(async () => fireEvent.click(outputs.getByRole('button', { name: 'Output variables' })));
    expect(outputs.getByText('text')).toBeTruthy();
  });

  it('retries and handles a failed Tool as Dify: a retry switch, then a default value or a fail branch', async () => {
    const tool: NodeDefinition = { type: 'tool', selector: { origin: 'builtin', name: 'read' }, arguments: { type: 'object', fields: {} }, result: { type: 'text' } };
    const actor = await open(undefined, tool);
    const read = () => actor.getSnapshot().context.document!.block.nodes.model;
    fireEvent.click(inspector().getByRole('switch', { name: 'Retry on failure' }));
    expect(read()).toMatchObject({ retry: { max_retries: 3, interval_seconds: 1 } });
    const interval = inspector().getByRole('textbox', { name: 'Retry interval (seconds)' });
    fireEvent.change(interval, { target: { value: '1.001' } }); fireEvent.blur(interval);
    expect(read()).toMatchObject({ retry: { interval_seconds: 1.001 } });
    fireEvent.change(interval, { target: { value: '0.099' } }); fireEvent.blur(interval);
    expect(interval.getAttribute('aria-invalid')).toBe('true');
    expect(inspector().getByText(/effects .* can repeat/)).toBeTruthy();
    await act(async () => fireEvent.click(inspector().getByRole('button', { name: 'Error handling strategy' })));
    await act(async () => fireEvent.click(await screen.findByRole('menuitem', { name: /^Default value/ })));
    expect(read()).toMatchObject({ on_error: { type: 'default_value', value: '' } });
    await act(async () => fireEvent.click(inspector().getByRole('button', { name: 'Error handling strategy' })));
    await act(async () => fireEvent.click(await screen.findByRole('menuitem', { name: /^Fail branch/ })));
    expect(read()).toMatchObject({ on_error: { type: 'fail_branch' } });
    const card = document.querySelector<HTMLElement>('.react-flow__node[aria-label="Tool node model"]')!;
    expect(card.querySelector('[data-handleid="fail"]')).toBeTruthy();
  });

  it('configures a Loop as Dify: loop variables, termination conditions and a maximum count', async () => {
    const loop: NodeDefinition = { type: 'loop', loop_count: 10, body: { nodes: { model_start: { type: 'start' } }, edges: [] } };
    const actor = await open(undefined, loop);
    const read = () => actor.getSnapshot().context.document!.block.nodes.model;
    fireEvent.click(inspector().getByRole('button', { name: 'Add loop variable' }));
    expect(read()).toMatchObject({ loop_variables: [{ label: 'var_1', var_type: 'string', value: { type: 'literal', value: '' } }] });
    await chooseCossOption(inspector().getByRole('combobox', { name: 'Variable type' }), 'number');
    expect(read()).toMatchObject({ loop_variables: [{ var_type: 'number', value: { type: 'literal', value: 0 } }] });
    await chooseCossOption(inspector().getByRole('combobox', { name: 'Input Mode' }), 'Variable');
    expect(read()).toMatchObject({ loop_variables: [{ value: { type: 'reference', path: [] } }] });
    fireEvent.click(inspector().getByRole('button', { name: 'Add condition' }));
    expect(read()).toMatchObject({ break_condition: { type: 'and', predicates: [{ type: 'equal' }] } });
    fireEvent.click(inspector().getByRole('button', { name: 'Remove condition 1' }));
    expect(read()).not.toHaveProperty('break_condition');
    const count = inspector().getByRole('textbox', { name: 'Maximum Loop Count' });
    fireEvent.change(count, { target: { value: '4294967295' } });
    fireEvent.blur(count);
    expect(read()).toMatchObject({ loop_count: 4294967295 });
    fireEvent.click(inspector().getByRole('button', { name: 'Remove var_1' }));
    expect(read()).not.toHaveProperty('loop_variables');
  });

  it('configures an Iteration as Dify: parallel mode, error response and flattening', async () => {
    const iteration: NodeDefinition = { type: 'iteration', iterator: { type: 'reference', path: [] }, output: { type: 'reference', path: [] }, parallel_nums: 10, body: { nodes: { model_start: { type: 'start' } }, edges: [] } };
    const actor = await open(undefined, iteration);
    const read = () => actor.getSnapshot().context.document!.block.nodes.model;
    expect(inspector().queryByRole('textbox', { name: 'Maximum parallelism' })).toBeNull();
    fireEvent.click(inspector().getByRole('switch', { name: 'Parallel Mode' }));
    expect(read()).toMatchObject({ is_parallel: true });
    const count = inspector().getByRole('textbox', { name: 'Maximum parallelism' });
    fireEvent.change(count, { target: { value: '11' } });
    fireEvent.blur(count);
    expect(read()).toMatchObject({ parallel_nums: 11 });
    await act(async () => fireEvent.click(inspector().getByRole('button', { name: 'Error response method' })));
    await act(async () => fireEvent.click(await screen.findByRole('menuitem', { name: 'Continue on Error' })));
    expect(read()).toMatchObject({ error_handle_mode: 'continue_on_error' });
    fireEvent.click(inspector().getByRole('switch', { name: 'Flatten Output' }));
    expect(read()).toMatchObject({ flatten_output: false });
  });

  it('names a source Tool by its source and tool, with its arguments as one value', async () => {
    const tool: NodeDefinition = { type: 'tool', selector: { origin: 'source', source_id: '', name: '' }, arguments: { type: 'object', fields: {} }, result: { type: 'text' } };
    await open(undefined, tool);
    expect(inspector().getByRole('textbox', { name: 'Source ID' }).getAttribute('aria-invalid')).toBe('true');
    expect(inspector().getByRole('group', { name: 'Arguments' })).toBeTruthy();
  });

  it('handles failure as Dify: retries, then a default value or a fail branch whose connections leave with it', async () => {
    const actor = await open();
    const model = () => actor.getSnapshot().context.document!.block.nodes.model;
    const failing = () => actor.getSnapshot().context.document!.block.edges!.filter(edge => edge.from === 'model' && edge.port === 'fail');
    fireEvent.click(inspector().getByRole('switch', { name: 'Retry on failure' }));
    fireEvent.change(inspector().getByRole('spinbutton', { name: 'Max retries (times)' }), { target: { value: '5' } });
    const choose = async (strategy: RegExp) => {
      await act(async () => fireEvent.click(inspector().getByRole('button', { name: 'Error handling strategy' })));
      await act(async () => fireEvent.click(await screen.findByRole('menuitem', { name: strategy })));
    };
    await choose(/^Fail branch/);
    act(() => actor.send({ type: 'EDIT', apply: document => connect(document, [], 'model', 'fail', 'done') }));
    expect(model()).toMatchObject({ retry: { max_retries: 5, interval_seconds: 1 }, on_error: { type: 'fail_branch' } });
    expect(failing()).toHaveLength(1);
    expect(screen.getByText('On failure', { selector: 'small' })).toBeTruthy();
    await choose(/^Default value/);
    expect(model()).toMatchObject({ on_error: { type: 'default_value', text: '' } });
    expect(failing()).toHaveLength(0);
  });
});

it.each(['9007199254740993', '1e309', '-0', '1e'])('keeps unsafe/incomplete Tool constants as dirty drafts across panel changes: %s', async text => {
  const tool: NodeDefinition = { type: 'tool', selector: { origin: 'builtin', name: 'read' }, arguments: { type: 'object', fields: {} }, result: { type: 'text' } };
  const actor = await open(undefined, tool);
  fireEvent.change(inspector().getByRole('textbox', { name: 'offset' }), { target: { value: text } });
  fireEvent.blur(inspector().getByRole('textbox', { name: 'offset' }));
  expect(Object.values(actor.getSnapshot().context.drafts)).toMatchObject([{ text, error: { kind: text === '1e' ? 'syntax' : 'number' } }]);
  const other = [...document.querySelectorAll<HTMLElement>('.react-flow__node')].find(node => node.getAttribute('aria-label') !== 'Tool node model')!;
  act(() => other.focus()); fireEvent.keyDown(other, { key: 'Enter' }); select('Tool node model');
  expect((inspector().getByRole('textbox', { name: 'offset' }) as HTMLInputElement).value).toBe(text);
  save(); expect(writes).toHaveLength(0);
  expect(actor.getSnapshot().context.document!.block.nodes.model).toMatchObject({ arguments: { fields: {} } });
});

it.each(['{"x":1e309}', '{"x":-0}', '{"x":9007199254740993}', '{ unfinished'])('keeps unsafe/invalid Tool JSON as a draft: %s', async text => {
  const tool: NodeDefinition = { type: 'tool', selector: { origin: 'builtin', name: 'read' }, arguments: { type: 'object', fields: {} }, result: { type: 'text' } };
  const actor = await open(undefined, tool);
  const control = await screen.findByRole('textbox', { name: 'JSON' });
  changeJson(control, text); fireEvent.blur(control);
  const pending = readJson(control);
  expect(Object.values(actor.getSnapshot().context.drafts)).toMatchObject([{ text: pending, error: { kind: text === '{ unfinished' ? 'syntax' : 'number' } }]);
  const other = [...document.querySelectorAll<HTMLElement>('.react-flow__node')].find(node => node.getAttribute('aria-label') !== 'Tool node model')!;
  act(() => other.focus()); fireEvent.keyDown(other, { key: 'Enter' }); select('Tool node model');
  expect(readJson(await screen.findByRole('textbox', { name: 'JSON' }))).toBe(pending);
  save(); expect(writes).toHaveLength(0);
});

it.each(['object', 'literal'] as const)('edits and clears a Tool constant in %s arguments without changing their representation', async kind => {
  const tool: NodeDefinition = { type: 'tool', selector: { origin: 'builtin', name: 'read' }, arguments: kind === 'object' ? { type: kind, fields: { offset: { type: 'literal', value: 12 } } } : { type: kind, value: { offset: 12 } }, result: { type: 'text' } };
  const actor = await open(undefined, tool), control = inspector().getByRole('textbox', { name: 'offset' });
  fireEvent.change(control, { target: { value: '13' } }); fireEvent.blur(control);
  const current = () => (actor.getSnapshot().context.document!.block.nodes.model as Extract<NodeDefinition, { type: 'tool' }>).arguments;
  expect(current()).toEqual(kind === 'object' ? { type: kind, fields: { offset: { type: 'literal', value: 13 } } } : { type: kind, value: { offset: 13 } });
  fireEvent.change(control, { target: { value: '' } }); fireEvent.blur(control);
  expect(current()).toEqual(kind === 'object' ? { type: kind, fields: {} } : { type: kind, value: {} });
  expect(actor.getSnapshot().context.drafts).toEqual({});
});

it.each(['object', 'literal'] as const)('uses the displayed payload as the draft base in %s Tool arguments', async kind => {
  const original = { x: 1 }, wrapper = { type: 'literal', value: original };
  const tool: NodeDefinition = { type: 'tool', selector: { origin: 'builtin', name: 'read' }, arguments: kind === 'object'
    ? { type: kind, fields: { options: { type: 'literal', value: original } } }
    : { type: kind, value: { options: original } }, result: { type: 'text' } };
  const actor = await open(undefined, tool), control = await screen.findByRole('textbox', { name: 'JSON' });
  changeJson(control, JSON.stringify(wrapper, null, 2));
  expect(Object.values(actor.getSnapshot().context.drafts)).toMatchObject([{ base: JSON.stringify(original, null, 2), text: JSON.stringify(wrapper, null, 2) }]);
  expect(screen.getAllByText('Unsaved changes', { exact: true }).length).toBeGreaterThan(0);
  changeJson(control, JSON.stringify(original, null, 2));
  expect(actor.getSnapshot().context.drafts).toEqual({});
  expect(screen.getAllByText('No unsaved changes', { exact: true }).length).toBeGreaterThan(0);
  changeJson(control, JSON.stringify(wrapper, null, 2)); fireEvent.blur(control);
  const argument = () => (actor.getSnapshot().context.document!.block.nodes.model as Extract<NodeDefinition, { type: 'tool' }>).arguments;
  const expected = kind === 'object' ? { type: kind, fields: { options: { type: 'literal', value: wrapper } } } : { type: kind, value: { options: wrapper } };
  expect(argument()).toEqual(expected);
  act(() => actor.send({ type: 'UNDO' })); expect(argument()).toEqual(tool.arguments);
  act(() => actor.send({ type: 'REDO' })); expect(argument()).toEqual(expected);
});

it.each(['object', 'array'] as const)('preserves and edits existing %s parameter expressions after catalog resolution', async kind => {
  const ref: Value = { type: 'reference', path: ['args', 'token'] };
  const expression: Value = kind === 'object' ? { type: kind, fields: { x: ref, values: { type: 'array', items: [ref] } } } : { type: kind, items: [ref, ref] };
  const tool: NodeDefinition = { type: 'tool', selector: { origin: 'builtin', name: 'read' }, arguments: { type: 'object', fields: { path: { type: 'literal', value: 'sample.txt' }, options: expression } }, result: { type: 'text' } };
  const initial = structuredClone(source(tool));
  initial.document!.block.input = { type: 'object', properties: { token: { type: 'string' } }, required: ['token'], additionalProperties: false };
  const contract = initial.vocabulary!.builtin_tools[0].input_schema as { properties: Record<string, unknown> };
  contract.properties.options = kind === 'object' ? { type: kind } : { type: kind, items: { type: 'string' } };
  const actor = await open(undefined, tool, initial);
  const current = () => (actor.getSnapshot().context.document!.block.nodes.model as Extract<NodeDefinition, { type: 'tool' }>).arguments;
  expect(current()).toEqual(tool.arguments); expect(actor.getSnapshot().context.past).toEqual([]); expect(actor.getSnapshot().context.drafts).toEqual({});
  const parameter = within(inspector().getByRole('group', { name: 'options' }));
  expect(parameter.getAllByRole('radio', { name: kind === 'object' ? 'Object' : 'Array', checked: true }).length).toBeGreaterThan(0);
  const slot = within(parameter.getByRole('group', { name: kind === 'object' ? 'x' : '[0]' }));
  expect(slot.getByRole('radio', { name: 'Reference', checked: true })).toBeTruthy();
  fireEvent.click(slot.getByRole('radio', { name: 'Literal' }));
  const control = slot.getByRole('textbox'); fireEvent.change(control, { target: { value: '"replacement"' } }); fireEvent.blur(control);
  const changed = structuredClone(tool.arguments) as Extract<Value, { type: 'object' }>;
  const replacement: Value = { type: 'literal', value: 'replacement' };
  if (changed.fields.options.type === 'object') changed.fields.options.fields.x = replacement;
  else if (changed.fields.options.type === 'array') changed.fields.options.items[0] = replacement;
  expect(current()).toEqual(changed);
  act(() => { actor.send({ type: 'UNDO' }); actor.send({ type: 'UNDO' }); }); expect(current()).toEqual(tool.arguments);
  act(() => { actor.send({ type: 'REDO' }); actor.send({ type: 'REDO' }); }); expect(current()).toEqual(changed);
});


it.each(['title', 'action', 'route'] as const)('applies focused %s drafts on Ctrl+S and keeps Undo/Redo authoritative', async kind => {
  const node: NodeDefinition = kind === 'route'
    ? { type: 'agent', profile: 'reviewer', task: [], output: { type: 'text' }, routes: [{ id: 'first', description: 'First' }, { id: 'second', description: 'Second' }] }
    : { type: 'review', content: [{ type: 'literal', value: 'Choose' }], actions: [{ id: 'first', title: 'First' }, { id: 'second', title: 'Second' }], timeout_seconds: '60' };
  const actor = await open(undefined, node);
  const label = kind === 'title' ? 'Button text' : kind === 'route' ? 'Route ID' : 'Action ID';
  const input = inspector().getAllByRole('textbox', { name: label })[0];
  act(() => input.focus()); fireEvent.change(input, { target: { value: 'replacement' } });
  expect(Object.keys(actor.getSnapshot().context.drafts)).toHaveLength(1);
  save();
  const document = (writes[0] as { document: WorkflowFileDocument }).document;
  expect(document.block.nodes.model).toMatchObject(kind === 'route' ? { routes: [{ id: 'replacement' }, {}] }
    : { actions: [kind === 'title' ? { title: 'replacement' } : { id: 'replacement' }, {}] });
  cleanup();
  const history = await open(undefined, node);
  const field = () => inspector().getAllByRole('textbox', { name: label })[0] as HTMLInputElement;
  fireEvent.change(field(), { target: { value: 'replacement' } }); fireEvent.blur(field());
  act(() => history.send({ type: 'UNDO' })); expect(field().value).toBe(kind === 'title' ? 'First' : 'first');
  fireEvent.blur(field()); expect(history.getSnapshot().context.document!.block.nodes.model).toEqual(node);
  act(() => history.send({ type: 'REDO' })); expect(field().value).toBe('replacement');
});

it.each(['title', 'route'] as const)('keeps a surviving %s draft attached when an earlier list item is removed', async kind => {
  const node: NodeDefinition = kind === 'route'
    ? { type: 'agent', profile: 'reviewer', task: [], output: { type: 'text' }, routes: [{ id: 'first', description: 'First' }, { id: 'second', description: 'Second' }] }
    : { type: 'review', content: [{ type: 'literal', value: 'Choose' }], actions: [{ id: 'first', title: 'First' }, { id: 'second', title: 'Second' }], timeout_seconds: '60' };
  const actor = await open(undefined, node);
  const label = kind === 'route' ? 'Route ID' : 'Button text';
  fireEvent.change(inspector().getAllByRole('textbox', { name: label })[1], { target: { value: 'pending' } });
  fireEvent.click(inspector().getByRole('button', { name: kind === 'route' ? 'Remove route first' : 'Remove action first' }));
  expect((inspector().getByRole('textbox', { name: label }) as HTMLInputElement).value).toBe('pending');
  expect(Object.values(actor.getSnapshot().context.drafts)[0].address.path[1]).toBe(0);
  save();
  const document = (writes[0] as { document: WorkflowFileDocument }).document;
  expect(document.block.nodes.model).toMatchObject(kind === 'route' ? { routes: [{ id: 'pending' }] } : { actions: [{ id: 'second', title: 'pending' }] });
});


it.each(['add', 'remove'] as const)('keeps an invalid End name draft through %s and structural Undo/Redo, then saves its correction', async operation => {
  const node: NodeDefinition = { type: 'return', outputs: [{ variable: 'first', value_selector: ['args', 'first'] }, { variable: 'second', value_selector: ['args', 'second'] }] };
  const actor = await open(undefined, node);
  const names = () => inspector().getAllByRole('textbox', { name: 'Variable name' }) as HTMLInputElement[];
  fireEvent.change(names()[1], { target: { value: '' } }); fireEvent.blur(names()[1]);
  expect(Object.values(actor.getSnapshot().context.drafts)[0].error).toEqual({ kind: 'empty' });
  fireEvent.click(inspector().getByRole('button', { name: operation === 'add' ? 'Add output variable' : 'Remove first' }));
  const index = operation === 'add' ? 1 : 0;
  const check = (index: number) => {
    expect(names()[index].value).toBe('');
    const drafts = Object.values(actor.getSnapshot().context.drafts);
    expect(drafts).toHaveLength(1); expect(drafts[0].address.path).toEqual(['outputs', index, 'variable']); expect(drafts[0].conflict).toBeUndefined();
  };
  check(index);
  act(() => actor.send({ type: 'UNDO' })); check(1);
  act(() => actor.send({ type: 'REDO' })); check(index);
  if (operation === 'add') fireEvent.click(inspector().getByRole('button', { name: 'Remove 3' }));
  fireEvent.change(names()[index], { target: { value: 'fixed' } }); fireEvent.blur(names()[index]);
  expect(actor.getSnapshot().context.drafts).toEqual({});
  save();
  expect(writes).toHaveLength(1);
  expect((writes[0] as { document: WorkflowFileDocument }).document.block.nodes.model).toMatchObject({ outputs: operation === 'add' ? [node.outputs[0], { variable: 'fixed', value_selector: ['args', 'second'] }] : [{ variable: 'fixed', value_selector: ['args', 'second'] }] });
});

it('renames a focused Loop variable and all bindings in one undoable transaction before Save', async () => {
  const variable = { label: 'ready', var_type: 'boolean' as const, value: { type: 'literal' as const, value: false } };
  const node: NodeDefinition = { type: 'loop', loop_count: 1, loop_variables: [variable], break_condition: { type: 'boolean', value: { type: 'reference', path: ['model', 'ready'] } },
    body: { nodes: { start: { type: 'start' }, assign: { type: 'assigner', items: [{ variable: ['model', 'ready'], operation: 'set', value: { type: 'literal', value: true } }] } }, edges: [{ from: 'start', to: 'assign' }] } };
  const initial = source(node);
  initial.document!.block.nodes.done = { type: 'return', outputs: [{ variable: 'ready', value_selector: ['model', 'ready'] }] };
  const actor = await open(undefined, node, initial);
  const input = () => inspector().getByRole('textbox', { name: 'Variable Name' }) as HTMLInputElement;
  fireEvent.change(input(), { target: { value: 'finished' } }); fireEvent.blur(input());
  const after = actor.getSnapshot().context.document!;
  expect(after.block.nodes.model).toMatchObject({ loop_variables: [{ label: 'finished' }], break_condition: { value: { path: ['model', 'finished'] } }, body: { nodes: { assign: { items: [{ variable: ['model', 'finished'] }] } } } });
  expect(after.block.nodes.done).toMatchObject({ outputs: [{ value_selector: ['model', 'finished'] }] });
  expect(actor.getSnapshot().context.past).toHaveLength(1);
  act(() => actor.send({ type: 'UNDO' })); expect(input().value).toBe('ready'); expect(actor.getSnapshot().context.document).toEqual(initial.document);
  act(() => actor.send({ type: 'REDO' })); expect(input().value).toBe('finished'); expect(actor.getSnapshot().context.document).toEqual(after);
  fireEvent.change(input(), { target: { value: 'saved' } }); save();
  expect(Object.keys(actor.getSnapshot().context.drafts)).toHaveLength(0);
  expect((writes[0] as { document: WorkflowFileDocument }).document.block.nodes.done).toMatchObject({ outputs: [{ value_selector: ['model', 'saved'] }] });
});

it.each([true, false])('keeps the empty string as an explicit catalog enum value (required=%s)', async required => {
  const node: NodeDefinition = { type: 'tool', selector: { origin: 'builtin', name: 'read' }, arguments: { type: 'object', fields: { mode: { type: 'literal', value: 'explicit' } } }, result: { type: 'text' } };
  const initial = source(node);
  initial.vocabulary!.builtin_tools = [{ ...readTool, input_schema: { type: 'object', properties: { mode: { type: 'string', enum: ['', 'explicit'] } }, required: required ? ['mode'] : [], additionalProperties: false } }];
  const actor = await open(undefined, node, initial);
  const select = inspector().getByRole('combobox', { name: 'mode' });
  await chooseCossOption(select, '""');
  expect(actor.getSnapshot().context.document!.block.nodes.model).toMatchObject({ arguments: { fields: { mode: { type: 'literal', value: '' } } } });
  expect(select.textContent).toContain('""');
  act(() => actor.send({ type: 'UNDO' })); expect(select.textContent).toContain('explicit');
  act(() => actor.send({ type: 'REDO' })); expect(select.textContent).toContain('""');
  await chooseCossOption(select, 'Not set');
  expect(actor.getSnapshot().context.document!.block.nodes.model).toMatchObject({ arguments: { fields: {} } });
  act(() => actor.send({ type: 'UNDO' })); save();
  expect((writes[0] as { document: WorkflowFileDocument }).document.block.nodes.model).toMatchObject({ arguments: { fields: { mode: { type: 'literal', value: '' } } } });
});


it.each(['add', 'remove_other', 'remove_before'] as const)('keeps an unfinished Assigner number bound through %s, history and save', async operation => {
  const loop: NodeDefinition = { type: 'loop', loop_count: 1, loop_variables: [{ label: 'n', var_type: 'number', value: { type: 'literal', value: 0 } }],
    body: { nodes: { start: { type: 'start' }, assign: { type: 'assigner', items: [10, 20].map(value => ({ variable: ['model', 'n'], operation: 'overwrite', value: { type: 'literal', value } })) } }, edges: [{ from: 'start', to: 'assign' }] } };
  const actor = await open(undefined, loop);
  select('Variable Assigner node assign · model/body');
  const numbers = () => inspector().getAllByRole('textbox', { name: 'Value' }) as HTMLInputElement[];
  const initialIndex = operation === 'remove_before' ? 1 : 0;
  fireEvent.change(numbers()[initialIndex], { target: { value: '1e' } }); fireEvent.blur(numbers()[initialIndex]);
  fireEvent.click(inspector().getByRole('button', { name: operation === 'add' ? 'Add variable' : operation === 'remove_other' ? 'Remove write 2' : 'Remove write 1' }));
  const check = (index: number) => {
    expect(numbers()[index].value).toBe('1e');
    const drafts = Object.values(actor.getSnapshot().context.drafts);
    expect(drafts).toHaveLength(1); expect(drafts[0].address.path).toEqual(['items', index, 'value', 'value']); expect(drafts[0].conflict).toBeUndefined();
  };
  check(0);
  act(() => actor.send({ type: 'UNDO' })); check(initialIndex);
  act(() => actor.send({ type: 'REDO' })); check(0);
  if (operation === 'add') fireEvent.click(inspector().getByRole('button', { name: 'Remove write 3' }));
  save(); expect(writes).toHaveLength(0); check(0);
  fireEvent.change(numbers()[0], { target: { value: '42' } }); fireEvent.blur(numbers()[0]);
  expect(actor.getSnapshot().context.drafts).toEqual({}); save();
  expect(writes).toHaveLength(1);
  const written = (writes[0] as { document: WorkflowFileDocument }).document.block.nodes.model;
  if (written.type !== 'loop' || written.body.nodes.assign.type !== 'assigner') throw new Error('fixture');
  expect(written.body.nodes.assign.items).toHaveLength(operation === 'add' ? 2 : 1);
  expect(written.body.nodes.assign.items[0]).toMatchObject({ variable: ['model', 'n'], value: { type: 'literal', value: 42 } });
});

it('turning off retry lets the user save after rejecting a retry duration', async () => {
  const tool: NodeDefinition = { type: 'tool', selector: { origin: 'builtin', name: 'read' }, result: { type: 'text' }, arguments: { type: 'object', fields: {} }, retry: { max_retries: 3, interval_seconds: 1.001 } };
  const actor = await open(undefined, tool);
  const interval = inspector().getByRole('textbox', { name: 'Retry interval (seconds)' });
  fireEvent.change(interval, { target: { value: '0.0001' } });
  fireEvent.blur(interval);
  expect(interval.getAttribute('aria-invalid')).toBe('true');
  fireEvent.click(inspector().getByRole('switch', { name: 'Retry on failure' }));
  expect(actor.getSnapshot().context.document!.block.nodes.model).not.toHaveProperty("retry");
  save();
  await act(async () => { await Promise.resolve(); });
  expect(writes).toHaveLength(1);
});
