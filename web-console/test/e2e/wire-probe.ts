import type { Page } from '@playwright/test';
import type { AttachmentTarget, CheckpointPage, EffectiveFieldRef, MethodResult, Notification, TraceDetail } from '../../../protocol/app-server/v110';
import { domainOriginalValue } from '../../../protocol/app-server/domain-observation';
import { sameTarget } from '../../../protocol/app-server/attachment-identity';
import { checkpointSnapshot } from '../../../protocol/app-server/projection';
import { METHOD_POLICY, requestLane, type MethodName } from '../../../protocol/app-server/method-policy';
import { RpcFailure } from '../../src/client/errors';

type NativeRead = 'session/checkpoint' | 'session/effectiveConfiguration';
type NativeReadResult<M extends NativeRead> = Extract<MethodResult, { type: M extends 'session/checkpoint' ? 'checkpoint' : 'effective_configuration' }>;

export async function wireProbe(page: Page, observer?: {
  notification?: (notification: Notification) => void;
  result?: (result: MethodResult) => void;
  retired?: () => void;
}) {
  const requests: { id: string | number; method: string; params: any }[] = [];
  const responses: { id: string | number; method: string; result: any }[] = [];
  const requestTimes = new Map<string | number, number>();
  const notifications: { method: string; params: any }[] = [];
  const threadSessions = new Map<string, string>();
  let lose: string | undefined;
  let lost = 0;
  let nextRead = 0;
  let hold = new Set<string>();
  const held: { method: string; send: () => void }[] = [];
  let currentAttachedTarget: ((sessionId: string) => Promise<AttachmentTarget>) | undefined;
  let nativeRead: ((method: NativeRead | 'session/effectiveConfigurationValueRead' | 'conversation/checkpointValueRead' | 'session/traceValueRead', params: object) => Promise<MethodResult>) | undefined;
  await page.routeWebSocket(/^wss?:\/\/[^/]+\/?$/, socket => {
    const server = socket.connectToServer();
    const methods = new Map<string | number, string>();
    type AttachmentObservation = {
      requestId?: string | number;
      target?: AttachmentTarget;
      error?: Error;
      waiters: { resolve: (target: AttachmentTarget) => void; reject: (error: Error) => void }[];
    };
    const attachments = new Map<string, AttachmentObservation>();
    const attaching = new Map<string | number, string>();
    const nodeReads = new Map<string | number, string>();
    const reads = new Map<string, { message: string; resolve: (result: MethodResult) => void; reject: (error: Error) => void }>();
    const ordinary = new Map<string | number, { message: string | Buffer; forwarded: boolean }>();
    const waitingReads: string[] = [];
    let activeRead: string | undefined;
    let retired = false;
    const forwardedOrdinary = () => Array.from(ordinary.values()).filter(request => request.forwarded).length;
    const pump = () => {
      if (retired) return;
      for (const request of ordinary.values()) {
        if (request.forwarded || forwardedOrdinary() + (activeRead ? 1 : 0) >= 6) continue;
        request.forwarded = true;
        server.send(request.message);
      }
      if (activeRead || forwardedOrdinary() >= 6) return;
      const id = waitingReads.shift();
      if (id) { activeRead = id; server.send(reads.get(id)!.message); }
    };
    const retire = () => {
      const firstRetirement = !retired;
      retired = true;
      for (const read of reads.values()) read.reject(new Error('Native read transport retired.'));
      reads.clear();
      waitingReads.length = 0; activeRead = undefined; ordinary.clear();
      methods.clear(); attaching.clear(); nodeReads.clear();
      for (const observation of attachments.values()) for (const waiter of observation.waiters) waiter.reject(new Error('Attached-target transport retired.'));
      attachments.clear();
      if (firstRetirement) observer?.retired?.();
    };
    currentAttachedTarget = sessionId => {
      if (retired) return Promise.reject(new Error('Attached target requires the current browser transport.'));
      const observation = attachments.get(sessionId) ?? { waiters: [] };
      attachments.set(sessionId, observation);
      if (observation.error) return Promise.reject(observation.error);
      if (observation.target) return Promise.resolve(observation.target);
      return new Promise((resolve, reject) => observation.waiters.push({ resolve, reject }));
    };
    nativeRead = (method, params) => {
      if (retired) return Promise.reject(new Error('Native read requires the current browser transport.'));
      if (reads.size >= 6) return Promise.reject(new Error('Native read fixture capacity reached: six pending reads.'));
      const id = `acceptance-read-${++nextRead}`;
      return new Promise((resolve, reject) => {
        reads.set(id, { message: JSON.stringify({ jsonrpc: '2.0', id, method, params }), resolve, reject });
        waitingReads.push(id); pump();
      });
    };
    socket.onClose((code, reason) => { retire(); server.close({ code, reason }); });
    server.onClose((code, reason) => { retire(); socket.close({ code, reason }); });
    socket.onMessage(message => {
      if (retired) return;
      const request = JSON.parse(String(message));
      if (request.method && request.id !== undefined) {
        requestTimes.set(request.id, performance.now());
        requests.push(request); methods.set(request.id, request.method);
        if (request.method === 'session/node') nodeReads.set(request.id, request.params.session_id);
        if (request.method === 'thread/resume') {
          const sessionId = threadSessions.get(request.params.threadId);
          if (!sessionId) throw new Error('Thread resume requires observed native Session/Node metadata.');
          const previous = attachments.get(sessionId);
          attachments.set(sessionId, { requestId: request.id, waiters: previous?.waiters ?? [] });
          attaching.set(request.id, sessionId);
        }
        if (Object.hasOwn(METHOD_POLICY, request.method) && requestLane(request.method as MethodName) === 'rpc') {
          const forwarded = !(activeRead && ordinary.size < 6 && forwardedOrdinary() + 1 >= 6);
          ordinary.set(request.id, { message, forwarded });
          if (forwarded) server.send(message);
          return;
        }
      }
      server.send(message);
    });
    server.onMessage(message => {
      if (retired) return;
      const response = JSON.parse(String(message));
      if (response.result?.type === 'session' || response.result?.type === 'session_transition' || response.result?.type === 'branch_accepted') {
        const session = response.result.session;
        threadSessions.set(session.active_conversation_id, session.id);
      }
      const nodeSession = nodeReads.get(response.id); nodeReads.delete(response.id);
      if (nodeSession && response.result?.type === 'node') threadSessions.set(response.result.node.conversation_id, nodeSession);
      if (response.result?.type === 'attached') threadSessions.set(response.result.target.conversation_id, response.result.target.session_id);
      const read = activeRead === response.id ? reads.get(response.id) : undefined;
      if (read) {
        reads.delete(response.id); activeRead = undefined;
        if (response.error) read.reject(new RpcFailure(response.error));
        else read.resolve(response.result);
        pump();
        return;
      }
      ordinary.delete(response.id);
      if (response.method) notifications.push(response);
      const method = methods.get(response.id);
      const attachedSession = attaching.get(response.id); attaching.delete(response.id);
      const deliver = () => {
        if (retired) return;
        if (method && method === lose && response.result) {
          lose = undefined; lost++;
          retire();
          socket.close({ code: 1011, reason: 'Acceptance: committed acknowledgement lost' });
          server.close();
          return;
        }
        socket.send(message);
        if (response.method) observer?.notification?.(response);
        if (method && response.result) observer?.result?.(response.result);
        const observation = attachedSession ? attachments.get(attachedSession) : undefined;
        if (observation && observation.requestId === response.id) {
          if (response.result?.type === 'attached') {
            observation.target = response.result.target;
            for (const waiter of observation.waiters) waiter.resolve(observation.target!);
          } else if (response.error) {
            observation.error = new Error(`Native attach rejected: ${JSON.stringify(response.error)}`);
            for (const waiter of observation.waiters) waiter.reject(observation.error);
          }
          observation.waiters = [];
        }
        if (response.method === 'session/closed') {
          const target: AttachmentTarget = response.params.target;
          const closed = attachments.get(target.session_id);
          if (sameTarget(closed?.target, target)) {
            closed!.target = undefined;
            closed!.error = new Error('Attached target closed on the current browser transport.');
            for (const waiter of closed!.waiters) waiter.reject(closed!.error);
            closed!.waiters = [];
          }
        }
      };
      if (method) {
        methods.delete(response.id);
        responses.push({ id: response.id, method, result: response.result });
        if (hold.delete(method)) {
          held.push({ method, send: deliver });
          pump();
          return;
        }
      }
      deliver();
      pump();
    });
  });
  return { requests, responses, notifications, requestTimes,
    projection(target: AttachmentTarget) {
      const newest = [...responses].reverse();
      const registration = newest.find(row => row.result?.type === 'subscribed'
        && sameTarget(row.result.target, target))?.result;
      if (!registration) return undefined;
      let view: import('../../../protocol/app-server/v110').ViewCheckpoint | undefined = newest.find(row => {
        if (row.method !== 'session/checkpoint' || row.result?.checkpoint?.cursor !== registration.after_cursor) return false;
        const owner = requests.find(request => request.id === row.id)?.params.target;
        return owner?.conversation_id === target.conversation_id && owner.runtime_incarnation === target.runtime_incarnation;
      })?.result.checkpoint;
      for (const note of notifications) {
        if (note.method === 'session/view' && sameTarget(note.params.target, target)
          && note.params.registration_id === registration.registration_id
          && (!view || BigInt(note.params.view.cursor) > BigInt(view.cursor))) view = note.params.view;
      }
      return view && checkpointSnapshot(view);
    },
    attachedTarget(sessionId: string) {
      if (!currentAttachedTarget) return Promise.reject(new Error('Attached target requires a browser transport.'));
      return currentAttachedTarget(sessionId);
    },
    loseNext: (method: string) => { lose = method; }, lost: () => lost,
    holdNext: (...methods: string[]) => { hold = new Set(methods); }, held: () => held.length,
    releaseHeld: (method?: string) => {
      const index = method === undefined ? 0 : held.findIndex(reply => reply.method === method);
      if (index >= 0) held.splice(index, 1)[0]?.send();
    },
    async read<M extends NativeRead>(method: M, target: AttachmentTarget): Promise<NativeReadResult<M>> {
      if (!nativeRead) throw new Error('Native read requires a browser transport.');
      const result = await nativeRead(method, { target });
      const expected = method === 'session/checkpoint' ? 'checkpoint' : 'effective_configuration';
      if (result?.type !== expected) throw new Error(`Unexpected native read result: ${JSON.stringify(result)}`);
      return result as NativeReadResult<M>;
    },
    async effectiveValueRead(target: AttachmentTarget, reference: EffectiveFieldRef, offset: number) {
      if (!nativeRead) throw new Error('Native read requires a browser transport.');
      const result = await nativeRead('session/effectiveConfigurationValueRead', { target, reference, offset, max_bytes: 65_536 });
      if (result.type !== 'configuration_value_chunk') throw new Error(`Unexpected native field result: ${JSON.stringify(result)}`);
      return result.chunk;
    },
    async traceDetail(target: AttachmentTarget | { session_id: string; node_id?: string | null }, page: CheckpointPage) {
      return domainOriginalValue<TraceDetail>(page, {
        current: () => true,
        page: async () => { throw new Error('An exact Trace detail must contain one native item.'); },
        value: async (cut, item, offset) => {
          if (!nativeRead) throw new Error('Native read requires a browser transport.');
          const result = await nativeRead('session/traceValueRead', {
            session_id: target.session_id,
            node_id: 'node_id' in target ? target.node_id ?? null : null,
            cut: cut.read_cut,
            domain: cut.domain,
            item_offset: Number(item.offset),
            path: [],
            offset,
            max_bytes: 65_536,
          });
          if (result.type !== 'checkpoint_value_chunk') throw new Error(`Unexpected native Trace range result: ${JSON.stringify(result)}`);
          return result.chunk;
        },
      });
    },
  };
}
