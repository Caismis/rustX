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

it('delivers ordered changes and retirement across UTF-8 partitions through the buffer limit', async () => {
  await fc.assert(fc.property(fc.array(fc.constantFrom(...ids)), fc.boolean(),
    fc.array(fc.nat()), async (changes, complete, splits) => {
      const frames = connected + changes.map(id => frame('changed', id)).join('') + frame('ended', ids[0])
        + (complete ? frame('ended', ids[1]) : '');
      const expected = {ready:true, changes, status:['ended', complete ? 'ended' : 'unknown']};
      for (const text of [frames, frames.padStart(65536)]) {
        const size = Buffer.byteLength(text);
        const cuts = splits.map(i => i % size).sort((a,b) => a-b);
        expect(await observe(text, [])).toEqual(expected);
        expect(await observe(text, cuts)).toEqual(expected);
      }
    }), propertyRuns());
});

it('checks the decoded buffer limit when a complete change arrives with adjacent frames', async () => {
  const change = frame('changed', ids[0]).padStart(65536);
  const text = connected + change + frame('ended', ids[0]);
  const end = Buffer.byteLength(connected + change);
  expect(await observe(text, [connected.length, end])).toEqual({ready:true, changes:[ids[0]], status:['ended','unknown']});
  // The current feed bounds the buffered chunk before splitting complete frames.
  expect(await observe(text, [connected.length, end + 1])).toEqual({ready:true, changes:[], status:['unknown','unknown']});
  expect(await observe(text, [])).toEqual({ready:false, changes:[], status:['unknown','unknown']});
});

it('reports lost settlement after a change followed by an oversized unfinished frame', async () => {
  const prefix = connected + frame('changed', ids[1]);
  const start = Buffer.byteLength(prefix);
  const text = prefix + ' '.repeat(65537) + frame('ended', ids[1]);
  for (const cuts of [[start], [start, start + 65536]]) {
    expect(await observe(text, cuts)).toEqual({ready:true, changes:[ids[1]], status:['unknown','unknown']});
  }
});
