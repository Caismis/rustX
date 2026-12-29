import { showSchemaJson } from './workflow-editor-actions';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createActor } from 'xstate';
import { exampleSource } from './workflow-fixtures';
import type { WorkflowFileDocument } from '../../protocol/app-server/v107';
import type { WorkflowEdit } from '../../protocol/app-server/workflow-documents.ts';
import type { WorkflowCommit } from '../shared/workspaces/host';
import { workflowEditorMachine } from '../src/app/workflows/machines/editor';
import { editorHolds, workflowSurfaceMachine } from '../src/app/workflows/machines/surface';
import type { WorkflowScopePort } from '../src/app/workflows/port';
import WorkflowEditor from '../src/app/workflows/ui/editor/WorkflowEditor';
import { chooseCossOption } from './coss-select';

const writes: { expected: string; edit: WorkflowEdit }[] = [];
let rawInput: Record<string, unknown> | undefined;
const port: WorkflowScopePort = {
  endpoint: 'ws://127.0.0.1:1/', scope: { kind: 'user' },
  analyze: () => new Promise(() => {}), toolCatalog: async () => ({ sources: [] }), modelChoices: () => new Promise(() => {}), list: () => new Promise(() => {}),
  read: async id => {
    const source = exampleSource('parallel_review');
    if (rawInput) source.document!.block.input = rawInput;
    return { ...source, id, revision: 'sha256:base' };
  },
  check: () => new Promise(() => {}),
  write: (_id, expected, edit) => { writes.push({ expected, edit }); return new Promise<WorkflowCommit>(() => {}); },
};

beforeEach(() => {
  writes.length = 0; rawInput = undefined;
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal('DOMMatrixReadOnly', class { m22 = 1; constructor() {} });
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); localStorage.clear(); });

it('clears the failed check notice after a successful dependency recheck', async () => {
  const check = vi.spyOn(port, 'check').mockRejectedValueOnce(new Error('offline')).mockResolvedValue({
    revision: null, profiles: ['reviewer'], agent_nodes: [], structure: { status: 'valid', outputs: {} },
    dependencies: { status: 'not_checked' }, explanation: null,
  });
  try {
    await mountSettings();
    const recheck = () => {
      fireEvent.click(screen.getByRole('button', { name: 'More file actions' }));
      fireEvent.click(screen.getByRole('menuitem', { name: /check dependencies/i }));
    };
    recheck();
    expect((await screen.findByRole('alert')).textContent).toContain('offline');
    recheck();
    await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
    expect(check).toHaveBeenCalledTimes(2);
  } finally {
    check.mockRestore();
  }
});

async function mountSettings() {
  const surface = createActor(workflowSurfaceMachine, { input: { ports: () => port } }).start();
  const editor = createActor(workflowEditorMachine, { input: { port, target: { endpoint: port.endpoint, scope: port.scope, id: 'flow' } } }).start();
  await act(async () => { await Promise.resolve(); });
  render(<WorkflowEditor surface={surface} editor={editor} scopeLabel="Global" />);
  fireEvent.click(screen.getByRole('button', { name: 'More file actions' }));
  fireEvent.click(screen.getByRole('menuitem', { name: 'Workflow settings' }));
  return editor;
}
async function openBlockSettings() {
  rawInput = { type: 'object' };
  const editor = await mountSettings();
  const field = showSchemaJson('Input fields');
  field.focus();
  return { editor, field };
}
const saveShortcut = (target: Element) => fireEvent.keyDown(target, { key: 's', ctrlKey: true });

it('offers total timeout presets and restores the omitted one-hour default', async () => {
  const editor = await mountSettings();
  const preset = screen.getByRole('combobox', { name: 'Total timeout' });
  for (const [label, seconds] of [['10 minutes', '600'], ['30 minutes', '1800'], ['2 hours', '7200'], ['4 hours', '14400'], ['1 hour (default)', undefined]] as const) {
    await chooseCossOption(preset, label);
    expect(editor.getSnapshot().context.document!.timeout_seconds).toBe(seconds);
  }
});

it('keeps an invalid total timeout draft and saves an omitted timeout when cleared', async () => {
  const editor = await mountSettings();
  await chooseCossOption(screen.getByRole('combobox', { name: 'Total timeout' }), 'Custom seconds');
  const timeout = screen.getByRole('textbox', { name: 'Total timeout (seconds)' });
  fireEvent.change(timeout, { target: { value: '1.001' } }); fireEvent.blur(timeout);
  expect(editor.getSnapshot().context.document!.timeout_seconds).toBe('1.001');
  fireEvent.change(timeout, { target: { value: '1.0001' } }); saveShortcut(timeout);
  expect(timeout.getAttribute('aria-invalid')).toBe('true');
  expect(writes).toHaveLength(0);
  fireEvent.change(timeout, { target: { value: '' } }); saveShortcut(timeout);
  expect(editor.getSnapshot().context.document!.timeout_seconds).toBeUndefined();
});

it('saves the focused field\'s valid text: Ctrl/Cmd+S applies it before writing', async () => {
  const { editor, field } = await openBlockSettings();
  const schema = { type: 'object', properties: { text: { type: 'string', maxLength: 65537, default: '中😀e\u0301' } } };
  fireEvent.change(field, { target: { value: JSON.stringify(schema) } });
  expect(document.activeElement).toBe(field);
  expect(editorHolds(editor)).toBe(true);
  saveShortcut(field);
  expect(writes).toHaveLength(1);
  expect((writes[0].edit as { document: WorkflowFileDocument }).document.block.input).toEqual(schema);
  expect(JSON.parse(field.value)).toEqual(schema);
  expect(editor.getSnapshot().context.drafts).toEqual({});
});

it('never writes focused invalid text, keeps it visible and protects it from silent loss', async () => {
  const { editor, field } = await openBlockSettings();
  fireEvent.change(field, { target: { value: '{ "type": "object", ' } });
  saveShortcut(field);
  expect(writes).toHaveLength(0);
  expect(field.value).toBe('{ "type": "object", ');
  expect(field.getAttribute('aria-invalid')).toBe('true');
  expect(screen.getByText(/Not valid JSON/)).toBeTruthy();
  expect(screen.getByText(/not applied yet/)).toBeTruthy();
  expect(editorHolds(editor)).toBe(true);
  expect(editor.getSnapshot().context.notice).toEqual({ kind: 'pending_fields', count: 1 });
});

it('never writes a number the browser would round, and says why', async () => {
  const { editor, field } = await openBlockSettings();
  fireEvent.change(field, { target: { value: '{"type": "object", "properties": {"n": {"const": 9007199254740993}}, "additionalProperties": false}' } });
  saveShortcut(field);
  expect(writes).toHaveLength(0);
  expect(Object.values(editor.getSnapshot().context.drafts).map(draft => draft.error)).toEqual([{ kind: 'number' }]);
  expect(screen.getByText(/would change in the browser editor/)).toBeTruthy();
});

it('edits a loaded length without truncating pasted astral characters or newlines', async () => {
  rawInput = { type: 'object', properties: { text: { type: 'string', maxLength: 65537, default: '中' } } };
  await mountSettings();
  fireEvent.click(screen.getAllByRole('button', { name: 'Edit text' })[0]);
  const dialog = within(screen.getByRole('dialog'));
  const max = dialog.getByLabelText('Max length') as HTMLInputElement;
  expect(max.value).toBe('65537');
  fireEvent.change(max, { target: { value: '3' } });
  const value = dialog.getByLabelText('Default value') as HTMLTextAreaElement;
  expect(value.hasAttribute('maxlength')).toBe(false);
  fireEvent.change(value, { target: { value: '😀\ne\u0301' } });
  fireEvent.click(dialog.getByRole('button', { name: 'Save' }));
  expect(dialog.getByRole('alert').textContent).toMatch(/longer than the max length/);
  expect(value.value).toBe('😀\ne\u0301');
  fireEvent.change(max, { target: { value: '4' } });
  fireEvent.click(dialog.getByRole('button', { name: 'Save' }));
  saveShortcut(screen.getByRole('complementary', { name: 'Inspector' }));
  expect(writes[0].edit).toMatchObject({ document: { block: { input: { properties: { text: { maxLength: 4, default: '😀\ne\u0301' } } } } } });
});

it('adds an optional input field through the dialog, validating it before one native schema edit', async () => {
  await mountSettings();
  const inspector = screen.getByRole('complementary', { name: 'Inspector' });
  fireEvent.click(within(inspector).getByRole('button', { name: 'Add input field' }));
  const dialog = within(screen.getByRole('dialog', { name: 'Add input field' }));
  const save = () => fireEvent.click(dialog.getByRole('button', { name: 'Save' }));
  fireEvent.change(dialog.getByLabelText('Variable name'), { target: { value: '1tone' } });
  save();
  expect(dialog.getByRole('alert').textContent).toMatch(/letters, digits and underscores/);
  fireEvent.change(dialog.getByLabelText('Variable name'), { target: { value: 'tone' } });
  fireEvent.change(dialog.getByLabelText('Max length'), { target: { value: '8' } });
  fireEvent.click(dialog.getByRole('button', { name: 'Add option' }));
  fireEvent.click(dialog.getByRole('button', { name: 'Add option' }));
  fireEvent.change(dialog.getByLabelText('Option 1'), { target: { value: 'formal' } });
  fireEvent.change(dialog.getByLabelText('Option 2'), { target: { value: 'casual' } });
  fireEvent.click(dialog.getByRole('radio', { name: /^Optional/ }));
  save();
  expect(dialog.getByRole('alert').textContent).toBe('Choose one of the options as the default.');
  await chooseCossOption(dialog.getByLabelText('Default value'), 'casual');
  save();
  expect(screen.queryByRole('dialog')).toBeNull();
  const rows = within(within(inspector).getByRole('list', { name: 'Input fields' })).getAllByRole('listitem');
  expect(rows.at(-1)!.textContent).toContain('tone');
  expect(rows.at(-1)!.textContent).toContain('OptionalString');
  saveShortcut(inspector);
  const input = (writes[0].edit as { document: WorkflowFileDocument }).document.block.input as { properties: Record<string, unknown>; required: string[] };
  expect(input.properties.tone).toEqual({ type: 'string', maxLength: 8, enum: ['formal', 'casual'], default: 'casual' });
  expect(input.required).not.toContain('tone');
});

it('titles a new node by its kind, numbered after the first, with the kind\'s description', async () => {
  const editor = await mountSettings();
  const add = () => {
    fireEvent.click(within(screen.getByRole('toolbar')).getByRole('button', { name: 'Add node' }));
    fireEvent.click(screen.getByRole('option', { name: 'Model' }));
  };
  add(); add();
  const nodes = (editor.getSnapshot().context.document!.editor!.nodes ?? []).filter(node => node.title?.startsWith('Model'));
  expect(nodes.map(node => [node.title, node.description])).toEqual([
    ['Model', 'Call a language model once to answer, summarize or extract from the input.'],
    ['Model 2', 'Call a language model once to answer, summarize or extract from the input.'],
  ]);
});
