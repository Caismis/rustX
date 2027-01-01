// @vitest-environment node
import { EventEmitter } from 'node:events';
import { beforeEach, afterEach, expect, it, vi } from 'vitest';
const boundary = vi.hoisted(() => ({ create: vi.fn() }));
vi.mock('node:worker_threads', () => ({ Worker: class { constructor(...args: unknown[]) { return boundary.create(...args); } } }));
vi.mock('../host/documents/converter', () => ({ OfficeConverter: class { render = vi.fn(); dispose = async () => {}; } }));
import { OfficeDocuments } from '../host/documents/operation';
import { FILE_PREVIEW_LIMITS } from '../shared/file-preview.ts';
import type { DocumentRequest } from '../shared/documents.ts';
function deferred<T>() { let resolve!: (v: T) => void; const promise = new Promise<T>(r => { resolve = r; }); return { promise, resolve }; }
afterEach(() => { boundary.create.mockReset(); vi.useRealTimers(); });
it.each(['cancel', 'timeout', 'failure'] as const)('parser %s retains settlement until worker termination, then releases timers/listeners', async mode => {
  vi.useFakeTimers();
  const entered = deferred<void>(), stopping = deferred<void>(), terminated = deferred<number>();
  const worker = Object.assign(new EventEmitter(), { terminate: vi.fn(() => { stopping.resolve(); return terminated.promise; }) });
  boundary.create.mockImplementation(() => { entered.resolve(); return worker; });
  const bytes = Buffer.from('bounded source'), signal = new AbortController();
  const request: DocumentRequest = { extension: 'docx', target: { node_id: 'node_00000000-0000-7000-8000-000000000001', session_id: 's', conversation_id: 'c', attachment_id: 'a', runtime_incarnation: '1' }, source: { kind: 'artifact', artifact_id: 'id' } };
  let settled = false;
  const result = documents.deriveDocument(request, async () => ({ data: Uint8Array.from(bytes) }), signal.signal).finally(() => { settled = true; });
  const rejected = expect(result).rejects.toThrow(mode === 'timeout' ? 'parser_timeout' : mode === 'failure' ? 'parser_failure' : 'obsolete');
  await entered.promise;
  if (mode === 'cancel') signal.abort();
  else if (mode === 'timeout') vi.advanceTimersByTime(15000);
  else worker.emit('error', new Error('worker failed'));
  await stopping.promise;
  expect(settled).toBe(false); expect(worker.terminate).toHaveBeenCalledOnce();
  expect(vi.getTimerCount()).toBe(0);
  terminated.resolve(1); await rejected;
  expect(settled).toBe(true); expect(worker.eventNames()).toEqual([]);
});
it('authorization and source budget are checked before any parser worker exists', async () => {
  const request: DocumentRequest = { extension: 'docx', target: { node_id: 'node_00000000-0000-7000-8000-000000000001', session_id: 's', conversation_id: 'c', attachment_id: 'a', runtime_incarnation: '1' }, source: { kind: 'artifact', artifact_id: 'id' } };
  await expect(documents.deriveDocument(request, async () => { throw new Error('revoked'); }, new AbortController().signal)).rejects.toThrow('revoked');
  await expect(documents.deriveDocument(request, async () => ({ data: new Uint8Array(FILE_PREVIEW_LIMITS.officeBytes + 1) }), new AbortController().signal)).rejects.toThrow('too_large');
  expect(boundary.create).not.toHaveBeenCalled();
});

let documents: OfficeDocuments;
beforeEach(() => { documents = new OfficeDocuments(); });
afterEach(async () => { await documents.dispose(); });
