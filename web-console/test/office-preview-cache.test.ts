// @vitest-environment node
import { readFileSync } from 'node:fs';
import { deferred } from '../host/documents/deferred';
import { afterEach, expect, it, vi } from 'vitest';
const { convert, warm } = vi.hoisted(() => ({ convert: vi.fn(), warm: vi.fn(async () => {}) }));
vi.mock('../host/documents/converter', () => ({ OfficeConverter: class { warm = warm; render = convert; dispose = async () => {}; } }));
import { OfficePreviewCache } from '../host/documents/cache';
import { OfficeDocuments } from '../host/documents/operation';
const source = (name = 'linked.docx') => Uint8Array.from(readFileSync(new URL(`./fixtures/documents/${name}`, import.meta.url)));
const owned: OfficeDocuments[] = [];
const create = () => { const value = new OfficeDocuments(); owned.push(value); return value; };
afterEach(async () => { await Promise.all(owned.splice(0).map(value => value.dispose())); convert.mockReset(); });
it('shares the converted content while each open verifies its own current source and owns its returned bytes', async () => {
  const cache = create(), data = source();
  convert.mockResolvedValue(Buffer.from('%PDF-cached'));
  const read = vi.fn(async (mode: 'probe' | 'full') => ({ data: mode === 'full' ? data : data.subarray(0, 1), version: 'first' }));
  const signal = new AbortController().signal;
  const first = await cache.deriveWorkspaceOffice('docx', read, signal);
  expect(read.mock.calls.flat()).toEqual(['probe', 'full', 'probe', 'probe']);
  first.preview.data.fill(0); read.mockClear();
  const next = await cache.deriveWorkspaceOffice('docx', read, signal);
  expect(read.mock.calls.flat()).toEqual(['probe']);
  expect(next.digest).toBe(first.digest);
  expect(new TextDecoder().decode(next.preview.data)).toBe('%PDF-cached');
  await cache.deriveWorkspaceOffice('docx', async () => ({ data, version: 'copy' }), signal);
  expect(convert).toHaveBeenCalledOnce();
});
it('rejects revoked access, replacement during conversion and an extension mismatch', async () => {
  const cache = create(), data = source(), signal = new AbortController().signal;
  convert.mockResolvedValue(Buffer.from('%PDF-validated'));
  await cache.deriveWorkspaceOffice('docx', async () => ({ data, version: 'a' }), signal);
  await expect(cache.deriveWorkspaceOffice('docx', async () => { throw Error('revoked'); }, signal)).rejects.toThrow('revoked');
  await expect(cache.deriveWorkspaceOffice('docx', async mode => ({ data, version: mode === 'probe' ? 'b' : 'a' }), signal)).rejects.toThrow('source_changed');
  let reads = 0;
  await expect(cache.deriveWorkspaceOffice('docx', async () => ({ data: source('sample.docx'), version: ++reads === 4 ? 'c' : 'b' }), signal)).rejects.toThrow('source_changed');
  await expect(cache.deriveWorkspaceOffice('pptx', async () => ({ data, version: 'a' }), signal)).rejects.toThrow();
  expect(convert).toHaveBeenCalledTimes(2);
});
it('failed or cancelled operations never seed the cache', async () => {
  const cache = create(), signal = new AbortController().signal;
  const read = async () => ({ data: source(), version: 'a' });
  convert.mockRejectedValueOnce(Error('converter_failure')).mockResolvedValue(Buffer.from('%PDF-success'));
  await expect(cache.deriveWorkspaceOffice('docx', read, signal)).rejects.toThrow('converter_failure');
  await cache.deriveWorkspaceOffice('docx', read, signal);
  await cache.deriveWorkspaceOffice('docx', async () => ({ data: source('sample.docx'), version: 'b' }), signal);
  expect(convert).toHaveBeenCalledTimes(3);
  await cache.dispose(); const fresh = create();
  const controller = new AbortController(); let reads = 0;
  await expect(fresh.deriveWorkspaceOffice('docx', async () => { if (++reads === 4) controller.abort(); return read(); }, controller.signal)).rejects.toMatchObject({ name: 'AbortError' });
  await fresh.deriveWorkspaceOffice('docx', read, signal);
  expect(convert).toHaveBeenCalledTimes(5);
});
it('bounds retained PDF count and bytes, refreshes LRU order, and releases all entries on clear', () => {
  const cache = new OfficePreviewCache(2, 10);
  cache.retain('a', Buffer.alloc(4)); cache.retain('b', Buffer.alloc(4)); cache.get('a');
  cache.retain('c', Buffer.alloc(4)); expect(cache.get('b')).toBeUndefined(); expect(cache.get('a')).toHaveLength(4);
  cache.retain('large', Buffer.alloc(8)); expect(cache.get('a')).toBeUndefined(); expect(cache.get('c')).toBeUndefined();
  cache.retain('oversized', Buffer.alloc(11)); expect(cache.get('large')).toHaveLength(8); expect(cache.get('oversized')).toBeUndefined();
  cache.clear(); expect(cache.get('large')).toBeUndefined();
});

it('does not submit a replaced workspace snapshot after waiting for warmup', async () => {
  const cache = create(), data = source();
  const started = deferred<void>(), gate = deferred<void>();
  warm.mockImplementationOnce(() => { started.resolve(); return gate.promise; });
  let version = 'original';
  const work = cache.deriveWorkspaceOffice('docx', async () => ({ data, version }), new AbortController().signal);
  await started.promise;
  version = 'replacement'; gate.resolve();
  await expect(work).rejects.toThrow('source_changed');
  expect(convert).not.toHaveBeenCalled();
});
