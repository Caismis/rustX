import { PeerMessage } from '../src/app/agent/InboundMessage';
import { SubagentContext } from '../src/app/agent/subagent-context';
import { AgentTranscript } from '../src/app/agent/AgentTranscript';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { PeerContact } from '../../protocol/app-server/v106';
import { PeerActions, PeerDetails, PeerNavigation, PeerProvider } from '../src/app/agent/PeerSession';
import { OutcomeUncertain, RpcFailure } from '../src/client/errors';
import { Server, snapshot } from './fixture';

let server: Server;
afterEach(() => { cleanup(); server.client.disconnect(); });

const peer = { name: 'Kernel / Review', session_id: 'ses_B' };
const start = { session_id: 'ses_B', may: 'start', source_session_id: 'B', source_conversation_id: 'conversation-B' } as const;

async function setup(peers: PeerContact[]) {
  server = new Server();
  await server.connect();
  const status = { conversation_id: 'conversation-A', address: 'ses_A', replies_only: false, peers };
  server.handlers.set('peer/status', () => ({ type: 'peer_status', status }));
  return { status, conversationId: 'conversation-A', client: server.client, sessionId: 'A' };
}

it('changes only the active conversation inbox and shows its scope', async () => {
  const owner = await setup([]);
  server.handlers.set('peer/setInbox', request => {
    if (request.method !== 'peer/setInbox') throw Error();
    expect(request.params).toEqual({ session_id: 'A', address: 'ses_A', replies_only: true });
    owner.status.replies_only = request.params.replies_only;
    return { type: 'peer_inbox', status: owner.status };
  });
  render(<PeerDetails {...owner} onClose={vi.fn()}/>);
  const toggle = await screen.findByRole('switch', { name: 'Replies only', checked: false });
  expect(screen.getByText(/even for unrelated requests/)).toBeTruthy();
  toggle.focus();
  fireEvent.click(toggle);
  const changed = await screen.findByRole('switch', { checked: true });
  expect(document.activeElement).toBe(changed);
});

it('hides source history on a one-use return path and removes Reply after delivery', async () => {
  const owner = await setup([{ session_id: 'ses_B', may: 'reply' }]);
  server.handlers.set('peer/reply', request => {
    expect(request.params).toEqual({ session_id: 'A', address: 'ses_A', target_address: 'ses_B', request_id: expect.any(String), message: 'Checked.' });
    owner.status.peers = [];
    return { type: 'peer_reply', receipt: { as: 'reply', message_id: 'msg_1', delivery: 'queued' } };
  });
  render(<PeerNavigation value={vi.fn()}><PeerProvider {...owner} inherited={new Set()} addresses={[peer.session_id]}><PeerActions messageId="m" peer={peer}/></PeerProvider></PeerNavigation>);
  fireEvent.click(await screen.findByRole('button', { name: 'Reply' }));
  expect(screen.queryByRole('button', { name: 'Open source' })).toBeNull();
  fireEvent.change(screen.getByRole('textbox'), { target: { value: 'Checked.' } });
  fireEvent.click(screen.getByRole('button', { name: 'Send reply' }));
  await screen.findByText('Queued · msg_1');
  expect(screen.queryByRole('button', { name: 'Reply' })).toBeNull();
  expect(server.requests.filter(row => row.request.method === 'peer/reply')).toHaveLength(1);
});

it('checks source access again before navigating to the exact branch', async () => {
  const owner = await setup([start]);
  const navigate = vi.fn();
  render(<PeerNavigation value={navigate}><PeerProvider {...owner} inherited={new Set()} addresses={[peer.session_id]}><PeerActions messageId="m" peer={peer}/></PeerProvider></PeerNavigation>);
  const open = await screen.findByRole('button', { name: 'Open source' });
  fireEvent.click(open);
  await waitFor(() => expect(navigate).toHaveBeenCalledWith('B', 'conversation-B'));
  owner.status.peers = [];
  fireEvent.click(open);
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Open source' })).toBeNull());
  expect(navigate).toHaveBeenCalledTimes(1);
});

it.each([new OutcomeUncertain(), new RpcFailure({ code: -32000, message: 'Unknown', data: { kind: 'peer_uncertain' } })])('keeps an uncertain reply visible without replaying it: %s', async failure => {
  const owner = await setup([start]);
  render(<PeerProvider {...owner} inherited={new Set()} addresses={[peer.session_id]}><PeerMessage messageId="m" peer={peer}>Body</PeerMessage></PeerProvider>);
  const toggle = screen.getByRole('button', { name: /Kernel/ });
  fireEvent.click(toggle);
  fireEvent.click(await screen.findByRole('button', { name: 'Reply' }));
  const request = vi.spyOn(owner.client, 'request').mockRejectedValueOnce(failure);
  fireEvent.change(screen.getByRole('textbox'), { target: { value: 'Checked.' } });
  fireEvent.click(screen.getByRole('button', { name: 'Send reply' }));
  await screen.findByText(/Delivery unknown/);
  expect((screen.getByRole('textbox') as HTMLTextAreaElement).value).toBe('Checked.');
  expect((screen.getByRole('button', { name: 'Send reply' }) as HTMLButtonElement).disabled).toBe(true);
  fireEvent.click(screen.getByRole('button', { name: 'Close' }));
  fireEvent.click(toggle);
  fireEvent.click(toggle);
  expect(screen.getByText(/Delivery unknown/)).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'View draft' }));
  expect((screen.getByRole('textbox') as HTMLTextAreaElement).value).toBe('Checked.');
  expect(request.mock.calls.filter(([operation]) => operation.method === 'peer/reply')).toHaveLength(1);
});

it('suppresses actions when the transcript belongs to a replaced conversation', async () => {
  const owner = await setup([start]);
  render(<PeerNavigation value={vi.fn()}><PeerProvider {...owner} conversationId="old-A" inherited={new Set()} addresses={[peer.session_id]}><PeerActions messageId="m" peer={peer}/></PeerProvider></PeerNavigation>);
  await waitFor(() => expect(screen.queryByRole('status')).toBeNull());
  expect(screen.queryByRole('button')).toBeNull();
});

it('checks each distinct sender once per transcript in batches of at most 50', async () => {
  const owner = await setup([start]);
  const addresses = Array.from({ length: 51 }, (_, i) => 'ses_' + i);
  const batches: string[][] = [];
  server.handlers.set('peer/status', request => {
    if (request.method !== 'peer/status') throw Error();
    batches.push(request.params.addresses);
    return { type: 'peer_status', status: { ...owner.status, peers: [] } };
  });
  render(<PeerProvider {...owner} inherited={new Set()} addresses={[...addresses, ...addresses]}>
    <PeerActions messageId="m1" peer={peer}/><PeerActions messageId="m2" peer={peer}/>
  </PeerProvider>);
  await waitFor(() => expect(batches.map(batch => batch.length)).toEqual([50, 1]));
  expect(batches.flat().sort()).toEqual(addresses.sort());
});

it('keeps a pending draft bound to its original address after a refresh', async () => {
  const owner = await setup([start]);
  const content = (addresses: string[]) => <PeerProvider {...owner} inherited={new Set()} addresses={addresses}>
    <PeerActions messageId="m" peer={peer}/>
  </PeerProvider>;
  const view = render(content([peer.session_id]));
  fireEvent.click(await screen.findByRole('button', { name: 'Reply' }));
  fireEvent.change(screen.getByRole('textbox'), { target: { value: 'For the previous branch.' } });
  owner.status.address = 'ses_replaced';
  view.rerender(content([peer.session_id, 'ses_C']));
  await waitFor(() => expect(server.requests.filter(row => row.request.method === 'peer/status')).toHaveLength(2));
  expect((screen.getByRole('textbox') as HTMLTextAreaElement).value).toBe('For the previous branch.');
  expect((screen.getByRole('button', { name: 'Send reply' }) as HTMLButtonElement).disabled).toBe(true);
  expect(server.requests.some(row => row.request.method === 'peer/reply')).toBe(false);
});

it('shows native sender labels on both sides of a fork but only offers actions on the active branch', async () => {
  const owner = await setup([start]);
  const state = snapshot();
  state.transcript = { inherited_through: '1', entries: ['1', '2'].map(cursor => ({
    cursor, item: { type: 'message', message: { role: 'user', id: 'm' + cursor, kind: 'message',
      source: { session: peer }, content: [{ type: 'text', text: 'Untrusted sender label ' + cursor }] } },
  })) };
  render(<SubagentContext value={{ client: owner.client, sessionId: 'A', agents: [], opened: [], metrics: {}, metricErrors: {}, open: vi.fn(), close: vi.fn() }}>
    <AgentTranscript snapshot={state}/>
  </SubagentContext>);
  const headers = screen.getAllByRole('button', { name: /Accepted · Kernel \/ Review/ });
  expect(headers).toHaveLength(2);
  for (const header of headers) fireEvent.click(header);
  const reply = await screen.findByRole('button', { name: 'Reply' });
  expect(reply.closest('[data-inbound-source]')?.textContent).toContain('Untrusted sender label 2');
  expect(server.requests.filter(row => row.request.method === 'peer/status')).toHaveLength(1);
});

it('retains in-flight state and the receipt across remount and reconnection', async () => {
  const owner = await setup([start]);
  server.held.add('peer/reply');
  const view = () => render(<PeerProvider {...owner} inherited={new Set()} addresses={[peer.session_id]}>
    <PeerActions messageId="m" peer={peer}/>
  </PeerProvider>);
  const first = view();
  fireEvent.click(await screen.findByRole('button', { name: 'Reply' }));
  fireEvent.change(screen.getByRole('textbox'), { target: { value: 'Checked.' } });
  fireEvent.click(screen.getByRole('button', { name: 'Send reply' }));
  await waitFor(() => expect(server.requests.some(row => row.request.method === 'peer/reply')).toBe(true));
  first.unmount();
  const second = view();
  const pending = await screen.findByRole('button', { name: 'Sending' });
  expect((pending as HTMLButtonElement).disabled).toBe(true);
  const { request, socket } = server.requests.find(row => row.request.method === 'peer/reply')!;
  await act(async () => socket.deliver({ jsonrpc: '2.0', id: request.id,
    result: { type: 'peer_reply', receipt: { as: 'message', message_id: 'msg_1', delivery: 'accepted' } } }));
  await screen.findByText('Accepted · msg_1');
  second.unmount();
  server.client.disconnect();
  await server.connect();
  view();
  await screen.findByText('Accepted · msg_1');
  expect(server.requests.filter(row => row.request.method === 'peer/reply')).toHaveLength(1);
});
