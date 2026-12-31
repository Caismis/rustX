// @vitest-environment node
import { afterEach, expect, it, vi } from 'vitest';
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
