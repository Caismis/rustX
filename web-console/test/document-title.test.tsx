import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it } from 'vitest';
import { App } from '../src/app/App';
import { Server, endpoint, snapshot } from './fixture';

let server: Server;
beforeEach(() => { localStorage.clear(); server = new Server(); });
afterEach(() => { cleanup(); server.client.disconnect(); });
const refreshTitles = () => act(async () => { await server.client.listSessions(); });
const open = (title: string) => act(async () => { fireEvent.click(screen.getByRole('button', { name: `Open ${title}` })); });

it('restores the title of an idle conversation outside the first catalog page without mounting it', async () => {
  for (let i = 0; i < 32; i++) server.snapshots.set(String(i), snapshot(String(i)));
  server.idleHistory.add('A');
  server.summaries.set('A', { name: 'Native report' });
  await server.connect();
  expect(server.client.getSnapshot().sessions.some(row => row.id === 'A')).toBe(false);
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
  await act(async () => { render(<App client={server.client} workspaceHost={server.workspaceHost}/>); });
  expect(screen.getByLabelText('Session title').textContent).toBe('Native report');
  expect(document.title).toBe('Native report — rustX');
  expect(server.requests.filter(row => row.request.method === 'session/summary')).toHaveLength(1);
  expect(server.requests.some(row => row.request.method === 'thread/resume')).toBe(false);
});

it('follows native naming and committed conversation focus without exposing previews or identities', async () => {
  server.summaries.set('A', { name: null, preview: 'Opening question' });
  await server.attached('A');
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
  document.title = 'stale title';
  const app = await act(async () => render(<App client={server.client} workspaceHost={server.workspaceHost}/>));
  expect(document.title).toBe('rustX');
  server.summaries.set('A', { name: null, generated_title: { text: 'Generated A', provenance: { type: 'local', conversation_id: 'conversation-A', message_id: 'opening', call_id: 'title-call' } } });
  await refreshTitles();
  expect(document.title).toBe('Generated A — rustX');
  await act(async () => { await server.client.renameSession('A', 'Manual A'); });
  expect(document.title).toBe('Manual A — rustX');
  server.summaries.set('B', { name: 'Background B' });
  await refreshTitles();
  expect(document.title).toBe('Manual A — rustX');
  await open('Background B');
  expect(document.title).toBe('Background B — rustX');
  await act(async () => { fireEvent.click(screen.getAllByRole('button', { name: 'New Conversation' })[0]); });
  expect(document.title).toBe('rustX');
  await open('Manual A');
  expect(document.title).toBe('Manual A — rustX');
  app.unmount();
  expect(document.title).toBe('rustX');
});

it('retains the conversation title under Settings and uses the product title in Workflows', async () => {
  server.handlers.set('workflow/list', request => {
    if (request.method !== 'workflow/list') throw new Error('Expected Workflow library read');
    return { type: 'workflow_library', library: { target: request.params.target, directory: '/workspace/.agents/workflows', absent_revision: 'missing', files: [], diagnostic: null } };
  });
  await server.attached('A');
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
  await act(async () => { render(<App client={server.client} workspaceHost={server.workspaceHost}/>); });
  expect(document.title).toBe('Session A — rustX');
  await act(async () => { fireEvent.click(screen.getByRole('button', { name: 'Settings' })); });
  expect(document.title).toBe('Session A — rustX');
  await act(async () => { fireEvent.click(screen.getByRole('button', { name: 'Home' })); });
  await act(async () => { fireEvent.click(screen.getByRole('button', { name: 'Workflows' })); });
  expect(document.title).toBe('rustX');
  await act(async () => { await server.client.renameSession('A', 'Revised while away'); });
  expect(document.title).toBe('rustX');
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Home' })));
  await open('Revised while away');
  expect(document.title).toBe('Revised while away — rustX');
});
