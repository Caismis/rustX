// @vitest-environment node
import { readFileSync } from 'node:fs';
import { afterEach, expect, it, vi } from 'vitest';
const convert = vi.hoisted(() => vi.fn());
vi.mock('../host/documents/converter', () => ({ OfficeConverter: class { warm = async () => {}; render = convert; dispose = async () => {}; } }));
import { OfficePreviewCache } from '../host/documents/cache';
import { OfficeDocuments } from '../host/documents/operation';
const source = (name = 'linked.docx') => Uint8Array.from(readFileSync(new URL(`./fixtures/documents/${name}`, import.meta.url)));
const owned: OfficeDocuments[] = [];
const create = () => { const value = new OfficeDocuments(); owned.push(value); return value; };
afterEach(async () => { await Promise.all(owned.splice(0).map(value => value.dispose())); convert.mockReset(); });
it('shares the converted content while each open verifies its own current source and owns its returned bytes', async () => {
  const cache = create(), data = source();
  convert.mockResolvedValue(Buffer.from('%PDF-cached'));
  let reads = 0;
  const read = async () => { reads++; return { data, version: 'first' }; };
  const first = await cache.deriveWorkspaceOffice('docx', read, new AbortController().signal);
  expect(reads).toBe(2); first.preview.data.fill(0);
  reads = 0;
  const next = await cache.deriveWorkspaceOffice('docx', async () => { reads++; return { data, version: 'current' }; }, new AbortController().signal);
  expect(reads).toBe(1); expect(convert).toHaveBeenCalledOnce();
  expect(new TextDecoder().decode(next.preview.data)).toBe('%PDF-cached');
});
it('cached PDF reuse cannot survive revoked access, source replacement, or an extension mismatch', async () => {
  const cache = create(), data = source();
  convert.mockResolvedValue(Buffer.from('%PDF-validated'));
  await cache.deriveWorkspaceOffice('docx', async () => ({ data }), new AbortController().signal);
  await expect(cache.deriveWorkspaceOffice('docx', async () => { throw Error('revoked'); }, new AbortController().signal)).rejects.toThrow('revoked');
  let reads = 0;
  await expect(cache.deriveWorkspaceOffice('docx', async () => ({ data: ++reads === 1 ? source('sample.docx') : data }), new AbortController().signal)).rejects.toThrow('source_changed');
  await expect(cache.deriveWorkspaceOffice('pptx', async () => ({ data }), new AbortController().signal)).rejects.toThrow();
  expect(convert).toHaveBeenCalledTimes(2);
});
it('a source change causes a fresh conversion and failed or cancelled operations never seed the cache', async () => {
  const cache = create(), data = source();
  convert.mockRejectedValueOnce(Error('converter_failure')).mockResolvedValue(Buffer.from('%PDF-success'));
  await expect(cache.deriveWorkspaceOffice('docx', async () => ({ data }), new AbortController().signal)).rejects.toThrow('converter_failure');
  await cache.deriveWorkspaceOffice('docx', async () => ({ data }), new AbortController().signal);
  await cache.deriveWorkspaceOffice('docx', async () => ({ data: source('sample.docx') }), new AbortController().signal);
  expect(convert).toHaveBeenCalledTimes(3);
  await cache.dispose(); const fresh = create();
  const controller = new AbortController(); let reads = 0;
  await expect(fresh.deriveWorkspaceOffice('docx', async () => { if (++reads === 2) controller.abort(); return { data }; }, controller.signal)).rejects.toMatchObject({ name: 'AbortError' });
  await fresh.deriveWorkspaceOffice('docx', async () => ({ data }), new AbortController().signal);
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
