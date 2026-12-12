import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { WorkspaceFiles, fileTabView, type WorkbenchCall } from '../src/app/components/WorkbenchFiles';
import type { WorkbenchResult } from '../shared/workspaces/workbench';
// Load the real host in Node so its schema and addon use file URLs under jsdom.
const { FixtureWorkspaceHost } = createRequire(join(process.cwd(), 'test/workbench-directory.test.tsx'))('./fixture-workspace-host.ts') as typeof import('./fixture-workspace-host');

afterEach(cleanup);
const file = (name: string) => ({ name, directory: false, link: false });

it('navigates a real large directory in bounded pages and restores focus in the embedded navigator', async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'workbench-tree-')));
  const host = new FixtureWorkspaceHost({ nativeFilesystem: 'shared', registrations: [{ id: 'root', cwd: root, displayName: 'Root' }],
    metadataFile: join(root, 'metadata.json'), endpoint: 'ws://localhost:8080' });
  try {
    mkdirSync(join(root, 'many'));
    for (let i = 0; i < 2049; i++) writeFileSync(join(root, 'many', `${i}.txt`), '');
    const scope = await host.listWorkspaces(), target = { workspace_id: scope.workspaces[0]!.id };
    const call: WorkbenchCall = (request, signal) => host.workbench(scope, { target, request }, signal);
    const view = fileTabView(), onOpen = vi.fn();
    const ui = render(<WorkspaceFiles {...{ call, view, onOpen }}/>);
    fireEvent.click(await ui.findByRole('button', { name: 'many' }));
    const next = await ui.findByRole('button', { name: 'Next page' });
    next.focus();
    const seen = new Set<string>();
    for (let page = 0; page <= 16; page++) {
      const rows = ui.container.querySelectorAll<HTMLButtonElement>('[data-files-path^="many/"] > button');
      expect(rows).toHaveLength(page === 16 ? 1 : 128);
      if (page) expect(document.activeElement).toBe(rows[0]);
      for (const row of rows) seen.add(row.title);
      if (page < 16) await act(async () => fireEvent.click(next));
    }
    expect(seen.size).toBe(2049);
    expect(view.levels.size).toBe(2);
    expect(view.levels.get('many')?.entries).toHaveLength(1);
    expect(ui.queryByRole('button', { name: 'Next page' })).toBeNull();
    const last = document.activeElement as HTMLButtonElement;
    const path = `many/${last.title}`;
    fireEvent.click(last);
    expect(onOpen).toHaveBeenCalledWith(path);
    ui.unmount();
    const navigator = render(<WorkspaceFiles {...{ call, view, onOpen }} embedded current={path}/>);
    const selected = navigator.getByRole('button', { name: last.title });
    expect(selected.getAttribute('aria-current')).toBe('page');
    expect(document.activeElement).toBe(selected);
    await act(async () => fireEvent.click(navigator.getByRole('button', { name: 'Reload from the beginning' })));
    writeFileSync(join(root, 'many', 'changed.txt'), '');
    const advance = navigator.getByRole('button', { name: 'Next page' });
    advance.focus(); fireEvent.click(advance);
    expect((await navigator.findByRole('alert')).textContent).toContain('directory changed');
    const restart = navigator.getByRole('button', { name: 'Reload from the beginning' });
    expect(document.activeElement).toBe(restart);
    expect(view.levels.has('many')).toBe(false);
    fireEvent.click(restart);
    await navigator.findByRole('button', { name: 'Next page' });
  } finally { await host.close(); rmSync(root, { recursive: true, force: true }); }
});

it('discards a late continuation when refresh replaces the tree revision', async () => {
  const view = fileTabView();
  let resolve!: (page: WorkbenchResult) => void;
  const pending = new Promise<WorkbenchResult>(ready => { resolve = ready; });
  let reads = 0, signal: AbortSignal | undefined;
  const call: WorkbenchCall = async (request, active) => {
    if (request.kind !== 'files') return {};
    if (request.continuation) { signal = active; return pending; }
    return ++reads === 1 ? { entries: [file('old')], nextDirectoryPage: 'next' } : { entries: [file('fresh')] };
  };
  const ui = render(<WorkspaceFiles call={call} view={view} onOpen={vi.fn()}/>);
  fireEvent.click(await ui.findByRole('button', { name: 'Next page' }));
  fireEvent.click(ui.getByRole('button', { name: 'Refresh' }));
  await ui.findByText('fresh');
  expect(signal?.aborted).toBe(true);
  await act(async () => resolve({ entries: [file('obsolete')] }));
  expect(view.levels.get('')?.entries).toEqual([file('fresh')]);
  expect(ui.queryByText('obsolete')).toBeNull();
});

it('ignores stale queries and resumes in the middle of a page after 200 matches', async () => {
  const view = fileTabView();
  let resolve!: (page: WorkbenchResult) => void;
  const delayed = new Promise<WorkbenchResult>(ready => { resolve = ready; });
  let queries = 0;
  const call: WorkbenchCall = async request => {
    if (request.kind !== 'files') return {};
    if (!view.levels.size) return { entries: [file('tree')] };
    if (request.continuation === 'second') return { entries: Array.from({ length: 73 }, (_, i) => file(`hit-${i + 128}`)) };
    if (++queries === 1) return delayed;
    return { entries: Array.from({ length: 128 }, (_, i) => file(`hit-${i}`)), nextDirectoryPage: 'second' };
  };
  const ui = render(<WorkspaceFiles call={call} view={view} onOpen={vi.fn()}/>);
  await ui.findByText('tree');
  fireEvent.click(ui.getByRole('button', { name: 'Search files' }));
  const input = ui.getByRole('searchbox');
  fireEvent.change(input, { target: { value: 'old' } });
  fireEvent.change(input, { target: { value: 'hit' } });
  const more = await ui.findByText('Continue search');
  await act(async () => resolve({ entries: [file('old.txt')] }));
  expect(ui.queryByText('old.txt')).toBeNull();
  expect(ui.container.querySelectorAll('[data-files-path]')).toHaveLength(200);
  fireEvent.click(more);
  await ui.findByText('hit-200');
  expect(ui.container.querySelectorAll('[data-files-path]')).toHaveLength(1);
  expect(ui.queryByText('Continue search')).toBeNull();
});

it('continues search past its page budget without consuming or replacing the tree page', async () => {
  const view = fileTabView(), onOpen = vi.fn();
  let searches = 0;
  const call: WorkbenchCall = async request => {
    if (request.kind !== 'files') return {};
    if (!request.continuation && !view.levels.size) return { entries: [file('tree')], nextDirectoryPage: 'tree-next' };
    if (request.continuation === 'tree-next') return { entries: [file('tree-end')] };
    searches++;
    return searches === 251 ? { entries: [file('match.txt')] } : { entries: [file('other')], nextDirectoryPage: String(searches) };
  };
  const ui = render(<WorkspaceFiles {...{ call, view, onOpen }}/>);
  await ui.findByText('tree');
  fireEvent.click(ui.getByRole('button', { name: 'Search files' }));
  const input = ui.getByRole('searchbox');
  fireEvent.change(input, { target: { value: 'match' } });
  const more = await ui.findByRole('button', { name: 'Continue search' });
  expect(searches).toBe(250);
  expect(ui.queryByText('No matching files')).toBeNull();
  fireEvent.click(more);
  fireEvent.click(await ui.findByText('match.txt'));
  expect(onOpen).toHaveBeenCalledWith('match.txt');
  fireEvent.change(input, { target: { value: '' } });
  expect(ui.getByText('tree')).toBeTruthy();
  fireEvent.click(ui.getByRole('button', { name: 'Next page' }));
  await ui.findByText('tree-end');
});
