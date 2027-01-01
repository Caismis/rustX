import { expect, it, vi } from 'vitest';
import { FirstSubmissions, type FirstDraft } from '../src/app/new-conversation/first-submit';
import { firstSubmitPort } from '../src/app/new-conversation/port';

const sessionId = 'sess';
const target = { session_id: sessionId, conversation_id: 'conv' } as const;

function churning(overrides?: { connection?: string }) {
  const state: any = {
    connection: overrides?.connection ?? 'connected',
    generation: 1,
    authorityRevision: 1,
    endpoint: 'ep',
    views: { [sessionId]: { id: sessionId, attachment: 'attaching', nodeId: 'n1', nodeConversationId:'conv', attachmentObservation: { epoch: 1 }, target } },
  };
  const requested: string[] = [];
  const sent: string[] = [];
  const ops: string[] = [];
  const client: any = {
    getSnapshot: () => state,
    request: vi.fn(async (req: any, _expected: string, _ack: unknown, _fence: unknown) => {
      requested.push(req.method);
      ops.push(`req:${req.method}`);
      if (req.method === 'session/read') return { session: { active_node: 'n1' } };
      return {};
    }),
    admitSessionOperation: vi.fn(async () => {
      state.authorityRevision += 1;
      state.connection = 'connected';
      return { current: () => true, validate: async () => true };
    }),
    ensureAttached(id: string, current: () => boolean) { return this.waitForAttachment(id, current); },
    waitForAttachment: vi.fn(async (_id: string, fence: () => boolean) => {
      ops.push('waitForAttachment');
      if (!fence()) throw new Error('Conversation connection changed. Your input was not sent.');
      state.views[sessionId].attachment = 'attached';
      state.authorityRevision += 1;
      state.connection = 'connected';
    }),
    target: vi.fn(() => target),
    attach: vi.fn(async () => {}),
    send: vi.fn(async (_id: string, text: string, _receipts: unknown, _delivery: string, { acknowledged }: { acknowledged: (a: any) => void }) => {
      sent.push(text);
      acknowledged({ message_id: 'm1' });
    }),
    upload: vi.fn(),
    uploadStatus: vi.fn(),
  };
  return { state, client, requested, sent, ops };
}

const draft: FirstDraft = { workspaceId: '', text: 'Fork follow-up', files: [] };

function run(client: any) {
  const owner = new FirstSubmissions();
  const port = firstSubmitPort(client, undefined as any, () => true, () => () => undefined, true);
  return owner.submit('draft', draft, port, undefined, undefined, sessionId);
}

it('existing-Session send survives the attach-window authority churn and is dispatched once', async () => {
  const { client, requested, sent, ops } = churning();
  expect(await run(client)).toBe(true);
  expect(client.waitForAttachment).not.toHaveBeenCalled();
  expect(requested).toEqual([]);
  expect(ops).toEqual([]);
  expect(client.send.mock.calls[0][4]).toMatchObject({ acknowledged: expect.any(Function), rejected: expect.any(Function), dispatchCurrent: expect.anything(), destination: {session_id:sessionId,node_id:'n1',conversation_id:'conv'} });
  expect(sent).toEqual(['Fork follow-up']);
});

it('existing-Session send is not replayed across a transient socket reconnect at the gesture', async () => {
  const { client, requested, sent } = churning({ connection: 'reconnecting' });
  expect(await run(client)).toBe(false);
  expect(requested).toEqual([]);
  expect(sent).toEqual([]);
});

it('existing-Session send still refuses once navigation ownership is gone', async () => {
  const { client } = churning();
  const owner = new FirstSubmissions();
  const port = firstSubmitPort(client, undefined as any, () => false, () => () => undefined, true);
  expect(await owner.submit('draft', draft, port, undefined, undefined, sessionId)).toBe(false);
  expect(client.waitForAttachment).not.toHaveBeenCalled();
  expect(client.send).not.toHaveBeenCalled();
});
