// @vitest-environment node
import * as fc from 'fast-check';
import { afterEach, expect, it, vi } from 'vitest';
import { propertyRuns } from '../../protocol/app-server/test-support/property-runs';
import { FileObservationFeed } from '../src/workspaces/file-observation';

const ids = ['file-界', 'file-🙂'];
const connected = '{"kind":"connected"}\n';
const frame = (kind: string, operationId: string) => `${JSON.stringify({kind, operationId})}\n`;
afterEach(() => vi.unstubAllGlobals());

async function observe(text: string, cuts: number[]) {
  const bytes = new TextEncoder().encode(text);
  const changes: string[] = [];
  const origin = 'http://localhost';
  vi.stubGlobal('location', new URL(origin));
  vi.stubGlobal('fetch', async (_url: string, init: RequestInit) => {
    const {channelId} = JSON.parse(String(init.body));
    return new Response(new ReadableStream({start(controller) {
      let offset = 0;
      for (const end of [...cuts, bytes.length]) {
        if (end > offset) controller.enqueue(bytes.subarray(offset, end));
        offset = end;
      }
      controller.close();
    }}), {headers: {'X-Rustx-Observation-Channel': channelId}});
  });
  const feed = new FileObservationFeed('/product-host', {authorityId:'host', endpoint:'ws://localhost'}, () => {});
  const records = ids.map(id => feed.add(id, () => changes.push(id)));
  const ready = await feed.ready.then(() => true, () => false);
  await Promise.all(records.map(record => record.done));
  const status = records.map(record => {
    try { feed.assertRetired(record); return 'ended'; }
    catch (error) { expect(error).toMatchObject({kind:'file_settlement_unknown'}); return 'unknown'; }
  });
  return {ready, changes, status};
}

it('delivers complete frames up to the first oversized change across UTF-8 cuts', async () => {
  const change = fc.record({
    id: fc.constantFrom(...ids),
    size: fc.oneof(fc.integer({min: 64, max: 4096}), fc.integer({min: 65534, max: 65538})),
  });
  await fc.assert(fc.property(fc.array(change, {minLength: 2, maxLength: 6}), fc.boolean(),
    fc.array(fc.nat()), async (events, complete, splits) => {
      const changes: string[] = [];
      let valid = true;
      let text = connected;
      const cuts: number[] = [];
      let offset = Buffer.byteLength(connected);
      for (const {id, size} of events) {
        const line = frame('changed', id).padStart(size);
        const bytes = Buffer.from(line);
        cuts.push(offset + bytes.indexOf('file-') + 'file-'.length + 1);
        offset += bytes.length;
        text += line;
        valid &&= size <= 65536;
        if (valid) changes.push(id);
      }
      text += frame('ended', ids[0]) + (complete ? frame('ended', ids[1]) : '');
      const length = Buffer.byteLength(text);
      cuts.push(...splits.map(i => i % length));
      const status = [valid ? 'ended' : 'unknown', valid && complete ? 'ended' : 'unknown'];
      const expected = {ready: true, changes, status};
      expect(await observe(text, [])).toEqual(expected);
      expect(await observe(text, cuts.sort((a, b) => a - b))).toEqual(expected);
    }), propertyRuns('A'));
});

it('retires each operation independently across reordered, duplicate and late notifications', async () => {
  const notification = fc.record({
    id: fc.constantFrom(...ids, 'unregistered'),
    kind: fc.constantFrom('changed', 'ended'),
  });
  await fc.assert(fc.property(fc.array(notification, {minLength: 1, maxLength: 24}), fc.array(fc.nat()),
    async (events, splits) => {
      const live = new Set(ids);
      const changes: string[] = [];
      for (const {id, kind} of events) {
        if (kind === 'ended') live.delete(id);
        else if (live.has(id)) changes.push(id);
      }
      const text = connected + events.map(({kind, id}) => frame(kind, id)).join('');
      const size = Buffer.byteLength(text);
      const cuts = splits.map(i => i % size).sort((a, b) => a - b);
      const status = ids.map(id => live.has(id) ? 'unknown' : 'ended');
      expect(await observe(text, cuts)).toEqual({ready: true, changes, status});
    }), propertyRuns('A'));
});

it('preserves the last permitted change with a trailing frame and rejects a longer change', async () => {
  for (const size of [65535, 65536, 65537]) {
    const change = frame('changed', ids[1]).padStart(size);
    const text = connected + change + frame('ended', ids[1]);
    const end = Buffer.byteLength(connected + change);
    const expected = size <= 65536
      ? {ready:true, changes:[ids[1]], status:['unknown','ended']}
      : {ready:true, changes:[], status:['unknown','unknown']};
    for (const cuts of [[], [connected.length, end - 1], [connected.length, end], [connected.length, end + 1]]) {
      expect(await observe(text, cuts)).toEqual(expected);
    }
  }
});

it('reports lost settlement after a change followed by an oversized unfinished frame', async () => {
  const prefix = connected + frame('changed', ids[1]);
  const start = Buffer.byteLength(prefix);
  const text = prefix + ' '.repeat(65537) + frame('ended', ids[1]);
  for (const cuts of [[start], [start, start + 65536]]) {
    expect(await observe(text, cuts)).toEqual({ready:true, changes:[ids[1]], status:['unknown','unknown']});
  }
});
