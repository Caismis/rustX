import { act, cleanup, fireEvent, render, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { MessageSearchHit } from '../../protocol/app-server/v108';
import { ConversationLive } from '../src/app/agent/ConversationLive';
import { SearchDestination, useMessageSearchNavigation } from '../src/app/agent/MessageSearchNavigation';
import { Server, snapshot, readingWindow } from './fixture';

const hit: MessageSearchHit = { session_id: 'A', node_id: 'node-A', conversation_id: 'conversation-A',
  source_conversation_id: 'ancestor', message_id: 'source', anchor_message_id: 'source', ordinal: '4',
  tool_occurrence: null, role: 'user', timestamp: 1000, title: 'A', workspace: '/', snippet: 'Earlier', highlights: [] };
const entry = { cursor: '4', item: { type: 'message' as const, message: { id: 'source', role: 'user' as const,
  source: 'human' as const, content: [{ type: 'text' as const, text: 'Earlier' }] } } };
let server: Server;
afterEach(() => { cleanup(); server.client.dispose(); vi.restoreAllMocks(); });

function Reader({ target, open }: { target: MessageSearchHit; open: (id: string) => void }) {
  const navigation = useMessageSearchNavigation(server.client, 'A', 1);
  return <><button type="button" onClick={() => void navigation.navigate(target, open)}>Select</button>
    {navigation.preview}
    <div data-conversation-scroll><SearchDestination value={navigation.live}>
      <ConversationLive client={server.client} sessionId="A" mode="chat" disabled={false} onHistorical={() => {}}/>
    </SearchDestination></div></>;
}

it.each([true, false])('lands on an inherited message (loaded %s)', async loaded => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), transcript: { entries: loaded ? [entry] : [] } });
  await server.attached('A');
  server.handlers.set('session/history', () => ({ type: 'session_history', conversation_id: 'conversation-A', window: { ...readingWindow({ entries: [entry] }), target_cursor: '4' } }));
  const open = vi.fn();
  const ui = render(<Reader target={hit} open={open}/>);
  fireEvent.click(ui.getByText('Select'));
  await waitFor(() => expect(open).toHaveBeenCalledWith('A'));
  await waitFor(() => expect(ui.container.querySelector('[data-search-highlight]')?.textContent).toContain('Earlier'));
  expect(server.windowRequests()).toHaveLength(loaded ? 0 : 1);
});

it('keeps the running attachment while reading and dismissing an inactive branch', async () => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), attempt: {
    attempt_id: 'running', phase: { type: 'running' }, turn: 0, in_flight: { message_id: 'streaming', blocks: [] },
  } });
  await server.attached('A');
  const before = server.client.getSnapshot().views.A;
  server.nodeSnapshots.set('old', { ...snapshot(), conversation_id: 'ancestor', transcript: { entries: [entry] } });
  const open = vi.fn();
  const ui = render(<Reader target={{ ...hit, node_id: 'old', conversation_id: 'ancestor' }} open={open}/>);
  fireEvent.click(ui.getByText('Select'));
  const request = await server.waitFor('session/history', 2);
  expect(request).toMatchObject({ params: { session_id: 'A', node_id: 'old', at: { type: 'message', id: 'source', cut: null } } });
  expect(await ui.findByText('Earlier')).toBeTruthy();
  fireEvent.click(ui.getByText('Close'));
  expect(ui.queryByText('Earlier')).toBeNull();
  expect(open).not.toHaveBeenCalled();
  expect(server.client.getSnapshot().views.A.target).toBe(before.target);
  expect(server.client.getSnapshot().views.A.history).toBe(before.history);
  expect(server.client.getSnapshot().views.A.snapshot?.attempt).toMatchObject({ attempt_id: 'running', phase: { type: 'running' } });
});

it.each(['dismiss', 'switch', 'delete'] as const)('drops late branch reads after %s', async action => {
  server = new Server();
  await server.attached('A');
  server.nodeSnapshots.set('old', { ...snapshot(), conversation_id: 'ancestor', transcript: { entries: [entry] } });
  server.held.add('session/history');
  const ui = render(<Reader target={{ ...hit, node_id: 'old', conversation_id: 'ancestor' }} open={vi.fn()}/>);
  fireEvent.click(ui.getByText('Select'));
  const close = await ui.findByText('Close');
  const request = await server.waitFor('session/history', 2);
  if (action === 'dismiss') fireEvent.click(close);
  else if (action === 'delete') {
    server.handlers.set('session/delete', () => ({ type: 'deletion', result: { status: 'deleted', session_id: 'A' } }));
    await act(async () => { await server.client.deleteSession('A', 'revision-A'); });
  } else server.summaries.set('A', { active_node: 'old', ownership_generation: '2' });
  await act(async () => server.reply(request));
  if (action === 'switch') expect(await ui.findByRole('alert')).toBeTruthy();
  expect(ui.queryByText('Earlier')).toBeNull();
  if (action !== 'delete') expect(server.client.getSnapshot().views.A.nodeId).toBe('node-A');
  else expect(ui.queryByRole('dialog')).toBeNull();
});

it('a newer loaded result supersedes a slow transcript landing', async () => {
  server = new Server();
  const newer = { ...entry, cursor: '5', item: { ...entry.item, message: { ...entry.item.message, id: 'newer' } } };
  server.snapshots.set('A', { ...snapshot(), transcript: { entries: [newer] } });
  await server.attached('A');
  server.handlers.set('session/history', () => ({ type: 'session_history', conversation_id: 'conversation-A', window: { ...readingWindow({ entries: [entry] }), target_cursor: '4' } }));
  server.held.add('session/history');
  const open = vi.fn();
  const ui = render(<Reader target={hit} open={open}/>);
  fireEvent.click(ui.getByText('Select'));
  const pending = await server.waitFor('session/history', 1);
  ui.rerender(<Reader target={{ ...hit, message_id: 'newer', anchor_message_id: 'newer' }} open={open}/>);
  fireEvent.click(ui.getByText('Select'));
  const landed = () => ui.container.querySelector('[data-search-highlight]')?.getAttribute('data-chat-anchor-key');
  await waitFor(() => expect(landed()).toBe('message:newer'));
  await act(async () => server.reply(pending));
  expect(landed()).toBe('message:newer');
  expect(server.client.getSnapshot().views.A.history?.window).toBeUndefined();
});

it('rejects a formerly active node when the server switches branches during lookup', async () => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), transcript: { entries: [entry] } });
  await server.attached('A');
  const open = vi.fn();
  const ui = render(<Reader target={hit} open={open}/>);
  server.held.add('session/node');
  fireEvent.click(ui.getByText('Select'));
  const request = await server.waitFor('session/node');
  server.nodeSnapshots.set('node-A', server.snapshots.get('A')!);
  server.summaries.set('A', { active_node: 'other', ownership_generation: '2' });
  await act(async () => server.reply(request));
  await ui.findByRole('alert');
  expect(open).not.toHaveBeenCalled();
  expect(ui.container.querySelector('[data-search-highlight]')).toBeNull();
});
