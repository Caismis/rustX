// @vitest-environment node
import { afterEach, expect, it, vi } from 'vitest';
import { FileObservationFeed } from '../src/workspaces/file-observation';

afterEach(() => vi.unstubAllGlobals());

it.each([false, true])('an observation survives a split inside a character (%s)', async split => {
  const id = 'α';
  const data = new TextEncoder().encode('{"kind":"connected"}\n{"kind":"changed","operationId":"α"}\n{"kind":"ended","operationId":"α"}\n');
  const end = data.indexOf(0xce) + 1;
  vi.stubGlobal('location', new URL('http://localhost'));
  vi.stubGlobal('fetch', async (_url: string, request: RequestInit) => new Response(
    new ReadableStream({ start(controller) {
      if (split) controller.enqueue(data.slice(0, end));
      controller.enqueue(data.slice(split ? end : 0));
      controller.close();
    } }), { headers: { 'X-Rustx-Observation-Channel': JSON.parse(String(request.body)).channelId } },
  ));
  const feed = new FileObservationFeed('/product-host', {authorityId:'host', endpoint:'ws://localhost'}, () => {});
  const notify = vi.fn();
  const item = feed.add(id, notify);
  await feed.ready;
  await item.done;
  expect(notify).toHaveBeenCalledTimes(1);
  feed.assertRetired(item);
});
