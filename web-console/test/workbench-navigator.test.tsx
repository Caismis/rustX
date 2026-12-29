import { PreviewDemand } from '../src/client/session-files';
import { RpcFailure } from '../src/client/errors';
import { WorkspaceHostError } from '../shared/workspaces/host';
import { nativeTool } from './native-tool-cases';
import { Tool } from '../src/app/agent/Tool';
import { createRef } from 'react';
import { act, cleanup, fireEvent, render, waitFor, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { Workbench, type WorkbenchHandle } from '../src/app/components/Workbench';
import { WorkbenchPreviewRetention, ToolFileLinks } from '../src/app/workbench-previews';
import { PreviewContentCache } from '../src/client/preview-content';
import { DockController } from '../src/presentation/dockkit/engine/controller';
import { getPane } from '../src/presentation/dockkit/engine/tree';
import { WorkspaceAuthority } from '../src/workspaces/authority';
import { PREVIEW_POLICY } from '../src/client/preview-policy';
import { Server } from './fixture';

let server: Server, stop: (() => void) | undefined;
afterEach(() => { cleanup(); stop?.(); server?.client.disconnect(); localStorage.clear(); });
async function fixture() {
  server = new Server(); await server.attached('A');
  const authority = new WorkspaceAuthority(server.workspaceHost); await authority.observe();
  const previews = new WorkbenchPreviewRetention(server.client, authority, new PreviewContentCache()); stop = previews.start();
  const scope = authority.getCatalog()!, target = { session_id: 'A', active_node: 'node-A' };
  const retained = previews.acquire(scope, target);
  server.workspaceHost.workbench = async (_scope, { request }) => {
    if (request.kind === 'resolve') return { path: request.path };
    if (request.kind === 'files') return { entries: ['a.txt', 'b.txt', 'c.txt'].map(name => ({ name, directory: false, link: false })) };
    if (request.kind === 'preview') {
      const data = new TextEncoder().encode(`Contents of ${request.path}`);
      return { preview: { data, bytes: data.byteLength, version: request.path, offset: request.read.kind === 'text' ? request.read.offset : 0, lines: 1, eof: true } };
    }
    return {};
  };
  const ref = createRef<WorkbenchHandle>();
  const ui = render(<Workbench fileRef={ref} host={server.workspaceHost} previews={previews} scope={scope} target={target} visible floatingVisible fullscreen={false} toggleFullscreen={() => {}} closePanel={() => {}}/>);
  let dock!: DockController;
  const original = DockController.prototype.openContent;
  vi.spyOn(DockController.prototype, 'openContent').mockImplementation(function (this: DockController, input) { dock = this; return original.call(this, input); });
  return { ui, ref, retained, get dock() { return dock; } };
}
it('the floating file navigator replaces its own file, disposes its old reader and leaves an existing destination copy intact', async () => {
  const f = await fixture();
  const { ui, ref, retained } = f;
  await act(async () => { await ref.current!.openFile('b.txt'); await ref.current!.openFile('a.txt'); });
  const { dock } = f;
  await ui.findByText('Contents of a.txt');
  const first = Object.values(dock.getSnapshot().state.tabs).find(tab => tab.contentId === 'file:a.txt')!;
  const existing = Object.values(dock.getSnapshot().state.tabs).find(tab => tab.contentId === 'file:b.txt')!;
  const oldReader = retained.views.get(first.id)!.preview!, disposed = vi.spyOn(oldReader, 'dispose');
  let floating!: ReturnType<DockController['floatTab']>;
  act(() => { floating = dock.floatTab(first.id, { x: 100, y: 150, width: 640, height: 500 }); });
  const pane = () => within(ui.container.querySelector<HTMLElement>(`[data-dockkit-float="${floating}"]`)!);
  fireEvent.click(pane().getByRole('button', { name: 'Show workspace files' }));
  fireEvent.click(await pane().findByRole('button', { name: 'c.txt' }));
  await pane().findByText('Contents of c.txt');
  expect(getPane(dock.getSnapshot().state, floating).rect).toEqual({ x: 100, y: 150, width: 640, height: 500 });
  await waitFor(() => expect(disposed).toHaveBeenCalledOnce());
  expect(retained.views.has(first.id)).toBe(false);
  expect(oldReader.owner.getSnapshot().text).toBeUndefined();
  fireEvent.click(pane().getByRole('button', { name: 'Show workspace files' }));
  fireEvent.click(await pane().findByRole('button', { name: 'b.txt' }));
  await pane().findByText('Contents of b.txt');
  const state = dock.getSnapshot().state;
  expect(state.tabs[existing.id]).toBe(existing);
  expect(getPane(state, floating).tabs).not.toContain(existing.id);
  expect(getPane(state, floating).rect).toEqual({ x: 100, y: 150, width: 640, height: 500 });
  expect(state.activePaneId).toBe(floating);
});

it('enforces the file-tab budget for a floated Files page while allowing file replacement at capacity', async () => {
  const f = await fixture();
  const { ui, ref } = f;
  await act(async () => {
    await ref.current!.openFile('a.txt');
    for (let index = 1; index < PREVIEW_POLICY.tabsPerSession; index++) await ref.current!.openFile(`other-${index}.txt`);
  });
  const { dock } = f;
  const first = Object.values(dock.getSnapshot().state.tabs).find(tab => tab.contentId === 'file:a.txt')!;
  act(() => { dock.addTab(dock.activeDockPaneId()); });
  fireEvent.click(ui.getByRole('button', { name: /^Workspace files/ }));
  const files = Object.values(dock.getSnapshot().state.tabs).find(tab => tab.kind === 'files')!;
  let filesPane!: ReturnType<DockController['floatTab']>;
  act(() => { filesPane = dock.floatTab(files.id); });
  const filesBody = within(ui.container.querySelector<HTMLElement>(`[data-dockkit-float="${filesPane}"]`)!);
  fireEvent.click(await filesBody.findByRole('button', { name: 'a.txt' }));
  expect(dock.getSnapshot().state.tabs[files.id]).toBe(files);
  expect(Object.values(dock.getSnapshot().state.tabs).filter(tab => tab.kind === 'file')).toHaveLength(PREVIEW_POLICY.tabsPerSession);
  expect(ui.getByRole('alert')).toBeTruthy();
  let filePane!: ReturnType<DockController['floatTab']>;
  act(() => { filePane = dock.floatTab(first.id); });
  const fileBody = () => within(ui.container.querySelector<HTMLElement>(`[data-dockkit-float="${filePane}"]`)!);
  fireEvent.click(fileBody().getByRole('button', { name: 'Show workspace files' }));
  fireEvent.click(await fileBody().findByRole('button', { name: 'c.txt' }));
  await fileBody().findByText('Contents of c.txt');
  const state = dock.getSnapshot().state;
  expect(state.tabs[first.id]).toBeUndefined();
  expect(state.tabs[files.id]).toBe(files);
  expect(Object.values(state.tabs).filter(tab => tab.kind === 'file')).toHaveLength(PREVIEW_POLICY.tabsPerSession);
});

it('opens unresolved references immediately and isolates a failed retry from a later selection', async () => {
  const { ui, ref } = await fixture();
  const ordinary = server.workspaceHost.workbench!;
  let release!: () => void, attempts = 0;
  server.workspaceHost.workbench = async (scope, call, signal) => {
    if (call.request.kind === 'resolve' && call.request.path === 'missing.txt') {
      if (++attempts === 1) throw new WorkspaceHostError('private path diagnostic', 'source_missing');
      await new Promise<void>(resolve => { release = resolve; });
    }
    return ordinary(scope, call, signal);
  };
  await act(async () => { await ref.current!.openFile('missing.txt'); });
  const failed = ui.container.querySelector<HTMLElement>('[data-workbench-file="missing.txt"]')!;
  expect(within(failed).getByRole('alert').textContent).toContain('The authorized source file is missing.');
  fireEvent.click(within(failed).getByRole('button', { name: 'Retry preview' }));
  expect(ui.getAllByRole('tab')).toHaveLength(1);
  expect(ui.queryByRole('alert')).toBeNull();
  await act(async () => { await ref.current!.openFile('later.txt'); release(); });
  await ui.findByText('Contents of later.txt');
  expect(ui.getAllByRole('tab')).toHaveLength(1);
  expect(ui.queryByText('Contents of missing.txt')).toBeNull();
});

it.each(['read', 'write', 'edit'])('keeps external %s clicks bound to the recorded occurrence and excludes ordinary links', async name => {
  const { ui, ref } = await fixture();
  const path = '/external/report.txt';
  const tool = nativeTool('tool-' + name, name, { path, offset: 2 }, []);
  const ordinary = server.workspaceHost.workbench!;
  server.workspaceHost.workbench = async (scope, call, signal) => {
    if (call.request.kind === 'resolve' && call.request.path === path) throw new WorkspaceHostError('outside', 'outside_workspace');
    return ordinary(scope, call, signal);
  };
  const reads: unknown[] = [];
  server.handlers.set('fs/readToolFile', request => {
    if (request.method !== 'fs/readToolFile') throw Error('unexpected request');
    reads.push(request.params);
    const text = 'first\nExternal content';
    const start = Number(request.params.offset), end = start === 0 ? 6 : text.length;
    return { type: 'file_chunk', chunk: { offset: String(start), nextOffset: start === 0 ? '6' : null,
      dataBase64: btoa(text.slice(start, end)), metadata: { size: String(text.length), revision: 'v1', identity: 'recorded', isFile: true, isDirectory: false, isSymlink: false } } };
  });
  await act(async () => { await ref.current!.openFile(path); });
  expect(ui.getByRole('alert')).toBeTruthy();
  expect(reads).toHaveLength(0);
  const card = render(<ToolFileLinks.Provider value={(file, tool) => { void ref.current!.openFile(file.path, file.line, tool); }}><Tool tool={tool}/></ToolFileLinks.Provider>);
  fireEvent.click(within(card.container).getByTitle(path));
  await ui.findByText('External content');
  expect(reads).toEqual([
    { target: server.client.getSnapshot().views.A.target, occurrence: tool.occurrence, path, offset: '0', maxBytes: 65536 },
    { target: server.client.getSnapshot().views.A.target, occurrence: tool.occurrence, path, offset: '6', maxBytes: 65536, expectedRevision: 'v1' },
  ]);
  expect(ui.queryByRole('button', { name: 'Open file location' })).toBeNull();
  expect(JSON.stringify(localStorage)).not.toContain(path);
});

it.each(['docx', 'pptx'])('requests a Client-rendered PDF for an external %s tool file', async extension => {
  const { ui, ref } = await fixture();
  const path = '/external/report.' + extension;
  const tool = nativeTool('tool-read', 'read', { path }, []);
  const calls: string[] = [];
  server.workspaceHost.workbench = async (_scope, { request }) => {
    calls.push(request.kind);
    throw new WorkspaceHostError('outside', 'outside_workspace');
  };
  const reads: unknown[] = [];
  server.handlers.set('fs/readToolFile', request => {
    if (request.method !== 'fs/readToolFile') throw Error('unexpected request');
    reads.push(request.params);
    return { type: 'file_chunk', chunk: { offset: '0', dataBase64: btoa('invalid'),
      metadata: { size: '7', revision: 'v1', identity: 'pdf', isFile: true, isDirectory: false, isSymlink: false } } };
  });
  await act(async () => { await ref.current!.openFile(path, undefined, { occurrence: tool.occurrence }); });
  await waitFor(() => expect(reads).toEqual([{ target: server.client.getSnapshot().views.A.target, occurrence: tool.occurrence, path, officePdf: true, offset: '0', maxBytes: 720896 }]));
  expect(calls).toEqual(['resolve']);
  await ui.findByRole('alert');
  let attempts = 0;
  server.handlers.set('fs/readToolFile', () => {
    if (++attempts > 2) throw Error('unexpected retry');
    throw new RpcFailure({ code: -32000, message: 'changed', data: { kind: 'session_file_read', reason: 'replaced' } });
  });
  await act(async () => { await ref.current!.openFile(path, undefined, { occurrence: tool.occurrence }); });
  await ui.findByRole('alert');
  expect(attempts).toBe(1);
});

it('pins the source revision and PDF identity across external Office chunks', async () => {
  const { retained } = await fixture();
  const source = { occurrence: nativeTool('tool-read', 'read', {}, []).occurrence, child_sequence: 3 };
  const read = retained.toolFileReader!(source, '/outside.docx');
  let changed = false;
  server.handlers.set('fs/readToolFile', request => {
    if (request.method !== 'fs/readToolFile') throw Error('unexpected request');
    const { offset, expectedRevision, child_sequence, officePdf } = request.params;
    expect(child_sequence).toBe(3);
    expect(officePdf).toBe(true);
    expect(expectedRevision).toBe(offset === '0' ? undefined : 'r1');
    return { type: 'file_chunk', chunk: { offset, nextOffset: offset === '0' ? '5' : null,
      dataBase64: btoa(offset === '0' ? '%PDF-' : '1.7'), metadata: { size: '8', revision: 'r1',
        identity: changed && offset !== '0' ? 'other' : 'pdf', isFile: true, isDirectory: false, isSymlink: false } } };
  });
  const signal = new AbortController().signal;
  const result = await read({ kind: 'office' }, signal);
  expect(new TextDecoder().decode(result.data)).toBe('%PDF-1.7');
  changed = true;
  await expect(read({ kind: 'office' }, signal)).rejects.toThrow('source_changed');
});

it('assembles external Office blocks in file order when the final block arrives first', async () => {
  const { retained } = await fixture();
  const source = { occurrence: nativeTool('tool-read', 'read', {}, []).occurrence };
  const read = retained.toolFileReader!(source, '/outside.pptx');
  const size = 704 * 1024;
  const pdf = '%PDF-' + 'a'.repeat(size - 5) + 'b'.repeat(size) + '%%EOF';
  server.held.add('fs/readToolFile');
  server.handlers.set('fs/readToolFile', request => {
    if (request.method !== 'fs/readToolFile') throw Error('unexpected request');
    const { offset, maxBytes, expectedRevision } = request.params;
    const start = Number(offset);
    expect(expectedRevision).toBe(start ? 'r1' : undefined);
    const part = pdf.slice(start, start + maxBytes);
    return { type: 'file_chunk', chunk: { offset, dataBase64: btoa(part), nextOffset: start + part.length < pdf.length ? String(start + part.length) : null,
      metadata: { size: String(pdf.length), revision: 'r1', identity: 'pdf', isFile: true, isDirectory: false, isSymlink: false } } };
  });
  const loading = read({ kind: 'office' }, new AbortController().signal);
  server.reply(await server.waitFor('fs/readToolFile', 1));
  const second = await server.waitFor('fs/readToolFile', 2);
  server.reply(await server.waitFor('fs/readToolFile', 3));
  server.reply(second);
  const result = await loading;
  expect(new TextDecoder().decode(result.data)).toBe(pdf);
});

it('keeps the Office reservation until both dispatched blocks settle after a failure', async () => {
  const { retained } = await fixture();
  const read = retained.toolFileReader!({ occurrence: nativeTool('tool-read', 'read', {}, []).occurrence }, '/outside.pptx');
  const size = 704 * 1024;
  const demand = new PreviewDemand(1, 1, 'capacity', () => false);
  const signal = new AbortController().signal;
  server.held.add('fs/readToolFile');
  server.handlers.set('fs/readToolFile', () => ({ type: 'file_chunk', chunk: {
    offset: '0', dataBase64: btoa('%PDF-' + 'a'.repeat(size - 5)), nextOffset: String(size),
    metadata: { size: String(size * 4), revision: 'r1', identity: 'pdf', isFile: true, isDirectory: false, isSymlink: false },
  } }));
  const loading = demand.run(signal, () => read({ kind: 'office' }, signal));
  const rejected = expect(loading).rejects.toThrow('source_changed');
  server.reply(await server.waitFor('fs/readToolFile', 1));
  const held = await server.waitFor('fs/readToolFile', 2);
  const failed = await server.waitFor('fs/readToolFile', 3);
  const next = vi.fn(async () => {});
  const retry = demand.run(signal, next);
  server.socket.deliver({ jsonrpc: '2.0', id: failed.id, error: { code: -32000, message: 'changed', data: { kind: 'session_file_read', reason: 'replaced' } } });
  await new Promise(resolve => setTimeout(resolve, 0));
  expect(next).not.toHaveBeenCalled();
  server.socket.deliver({ jsonrpc: '2.0', id: held.id, error: { code: -32000, message: 'missing', data: { kind: 'environment_resource_not_found' } } });
  await rejected;
  await retry;
  expect(next).toHaveBeenCalledOnce();
  expect(server.requests.filter(row => row.request.method === 'fs/readToolFile')).toHaveLength(3);
});

it('stops at the requested external text window and rejects a version change between chunks', async () => {
  const { retained } = await fixture();
  const source = { occurrence: nativeTool('tool-read', 'read', {}, []).occurrence, agent_id: 'child' };
  const offsets: string[] = [];
  server.handlers.set('fs/readToolFile', request => {
    if (request.method !== 'fs/readToolFile') throw Error('unexpected request');
    const { offset, agent_id } = request.params;
    expect(agent_id).toBe('child');
    offsets.push(offset);
    return { type: 'file_chunk', chunk: { offset, nextOffset: offset === '0' ? '6' : null,
      dataBase64: btoa(offset === '0' ? 'one\n2\n' : 'three'),
      metadata: { size: '11', revision: offset === '0' ? 'v1' : 'v2', identity: 'same', isFile: true, isDirectory: false, isSymlink: false } } };
  });
  const read = retained.toolFileReader!(source, '/external/file.txt'), signal = new AbortController().signal;
  const page = await read({ kind: 'text', offset: 2, limit: 1 }, signal);
  expect(new TextDecoder().decode(page.data)).toBe('2');
  expect(page).toMatchObject({ lines: 1, offset: 2, eof: false, version: 'v1' });
  expect(offsets).toEqual(['0']);
  await expect(read({ kind: 'bytes' }, signal)).rejects.toThrow('source_changed');
  expect(offsets).toEqual(['0', '0', '6']);
});

it('resolves absolute links to an existing workspace tab at capacity', async () => {
  const { ui, ref } = await fixture();
  const ordinary = server.workspaceHost.workbench!;
  server.workspaceHost.workbench = async (scope, call, signal) => call.request.kind === 'resolve'
    ? { path: call.request.path.replace(/^\/project\//, '') } : ordinary(scope, call, signal);
  for (let i = 0; i < PREVIEW_POLICY.tabsPerSession; i++) await act(async () => { await ref.current!.openFile(i + '.txt'); });
  await act(async () => { await ref.current!.openFile('/project/0.txt'); });
  expect(ui.queryByRole('alert')).toBeNull();
  expect(ui.getByRole('tab', { selected: true }).textContent).toContain('0.txt');
  expect(ui.getAllByRole('tab')).toHaveLength(PREVIEW_POLICY.tabsPerSession);
});

it('keeps a pending tab selected again before its path resolves', async () => {
  const { ui, ref } = await fixture();
  const ordinary = server.workspaceHost.workbench!;
  await act(async () => { await ref.current!.openFile('a.txt'); });
  let release!: () => void;
  server.workspaceHost.workbench = async (scope, call, signal) => {
    if (call.request.kind === 'resolve') await new Promise<void>(resolve => { release = resolve; });
    return ordinary(scope, call, signal);
  };
  let pending!: Promise<boolean>;
  await act(async () => { pending = ref.current!.openFile('b.txt'); });
  for (const index of [0, 1]) { const tab = ui.getAllByRole('tab')[index]; fireEvent.pointerDown(tab, { button: 0 }); fireEvent.click(tab); }
  expect(ui.getByRole('tab', { selected: true }).textContent).toContain('b.txt');
  await act(async () => { release(); await pending; });
  expect(ui.getByRole('tab', { selected: true }).textContent).toContain('b.txt');
  expect(ui.getByText('Contents of b.txt')).toBeTruthy();
});

it('a delayed reference does not reclaim focus from a newer split', async () => {
  const f = await fixture();
  const ordinary = server.workspaceHost.workbench!;
  let release!: () => void;
  server.workspaceHost.workbench = async (scope, call, signal) => {
    if (call.request.kind === 'resolve') await new Promise<void>(resolve => { release = resolve; });
    return ordinary(scope, call, signal);
  };
  let pending!: Promise<boolean>;
  await act(async () => { pending = f.ref.current!.openFile('slow.txt'); });
  const before = f.dock.getSnapshot().state.activePaneId;
  act(() => { f.dock.splitPane(before); });
  const next = f.dock.getSnapshot().state.activePaneId;
  expect(next).not.toBe(before);
  await act(async () => { release(); await pending; });
  expect(f.dock.getSnapshot().state.activePaneId).toBe(next);
});

it('sequential external pages start at the next line byte and pin its revision', async () => {
  const { retained } = await fixture();
  const source = { occurrence: nativeTool('tool-read', 'read', {}, []).occurrence };
  const text = '0123456789abcde\n'.repeat(15000);
  const starts: number[] = [], revisions: unknown[] = [];
  let transferred = 0;
  server.handlers.set('fs/readToolFile', request => {
    if (request.method !== 'fs/readToolFile') throw Error('unexpected request');
    const { offset, maxBytes, expectedRevision } = request.params;
    const start = Number(offset), part = text.slice(start, start + maxBytes);
    starts.push(start); revisions.push(expectedRevision); transferred += part.length;
    return { type: 'file_chunk', chunk: { offset, nextOffset: start + part.length === text.length ? null : String(start + part.length),
      dataBase64: btoa(part), metadata: { size: String(text.length), revision: 'v1', identity: 'recorded', isFile: true, isDirectory: false, isSymlink: false } } };
  });
  const signal = new AbortController().signal;
  const read = retained.toolFileReader!(source, '/outside.txt');
  for (const offset of [1, 5001, 10001]) {
    const page = await read({ kind: 'text', offset, limit: 5000 }, signal);
    expect(page.lines).toBe(5000);
  }
  expect(starts).toEqual([0, 65536, 80000, 145536, 160000, 225536]);
  expect(revisions).toEqual([undefined, 'v1', 'v1', 'v1', 'v1', 'v1']);
  expect(transferred).toBeLessThanOrEqual(text.length + 2 * 65536);
});

it.each(['save', 'busy'])('handles an external file %s between pages', async action => {
  const { ui, ref } = await fixture();
  const path = '/outside/changes.txt';
  const ordinary = server.workspaceHost.workbench!;
  server.workspaceHost.workbench = async (scope, call, signal) => {
    if (call.request.kind === 'resolve') throw new WorkspaceHostError('outside', 'outside_workspace');
    return ordinary(scope, call, signal);
  };
  const offsets: string[] = [];
  server.handlers.set('fs/readToolFile', request => {
    if (request.method !== 'fs/readToolFile') throw Error('unexpected request');
    const { offset, expectedRevision } = request.params;
    offsets.push(offset);
    if (expectedRevision) {
      throw new RpcFailure({ code: -32000, message: 'read refused', data: action === 'save'
        ? { kind: 'session_file_read', reason: 'replaced' } : { kind: 'environment_capacity_or_conflict' } });
    }
    const old = offsets.length === 1;
    const text = old ? 'original\n'.repeat(5000) + 'end' : 'new revision';
    return { type: 'file_chunk', chunk: { offset, nextOffset: null, dataBase64: btoa(text),
      metadata: { size: String(text.length), revision: old ? 'v1' : 'v2', identity: 'recorded', isFile: true, isDirectory: false, isSymlink: false } } };
  });
  await act(async () => { await ref.current!.openFile(path, undefined, { occurrence: nativeTool('tool-read', 'read', { path }, []).occurrence }); });
  const load = await ui.findByRole('button', { name: 'Load more' });
  await act(async () => { fireEvent.click(load); });
  if (action === 'save') {
    expect(offsets).toEqual(['0', '45000', '0']);
    expect(ui.container.querySelector('pre')?.textContent).toBe('new revision');
    expect(ui.queryByRole('alert')).toBeNull();
  } else {
    expect(offsets).toEqual(['0', '45000']);
    expect(ui.container.querySelector('pre')?.textContent).toContain('original');
    expect(ui.getByRole('alert').textContent).toContain('Preview capacity reached');
  }
});

it('workspace navigation outlives the display while tool reads retire with their proof', async () => {
  const { retained } = await fixture();
  const source = { occurrence: nativeTool('tool-read', 'read', {}, []).occurrence };
  const read = retained.toolFileReader!(source, '/outside.txt');
  server.held.add('session/detach');
  const leaving = server.client.focusSession();
  const detach = await server.waitFor('session/detach', 1);
  expect(retained.current()).toBe(true);
  expect(retained.toolFileReader).toBeUndefined();
  server.reply(detach);
  await leaving;
  await server.client.attach('A');
  expect(retained.current()).toBe(true);
  expect(retained.toolFileReader).toBeDefined();
  await expect(read({ kind: 'text', offset: 1, limit: 1 }, new AbortController().signal)).rejects.toThrow();
  expect(server.requests.some(row => row.request.method === 'fs/readToolFile')).toBe(false);
});
