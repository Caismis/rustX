import { afterEach, beforeEach, expect, it } from 'vitest';
import { Server, domainReceipt } from './fixture';

let server: Server;
beforeEach(async () => { server = new Server(); await server.attached('A'); });
afterEach(() => server.client.disconnect());

it('T15 opening a model picker resolves a deferred model from the same page cut', async () => {
  const result = domainReceipt('model_catalog.models', [null]);
  result.page.items[0].deferred = true;
  server.handlers.set('session/models', () => result);
  const model = { model: 'fixture/deferred', profiles: [] };
  server.handlers.set('conversation/checkpointValueRead', request => {
    if (request.method !== 'conversation/checkpointValueRead') throw Error('Wrong request');
    const { cut, domain, item_offset, path, offset } = request.params;
    expect(cut).toEqual(result.page.read_cut);
    const text = JSON.stringify(model);
    return { type: 'checkpoint_value_chunk', chunk: { cut, domain, item_offset, path, offset, readable_end: text.length,
      representation: 'canonical_json_v1', bytes_base64: btoa(text), next_offset: null } };
  });
  const before = server.requests.length;
  const loaded = await server.client.reads.modelCatalogRead(server.target('A'), () => true);
  expect(loaded.catalog.models).toEqual([model]);
  expect(loaded.page.items[0].deferred).toBe(true);
  expect(server.requests.slice(before).map(row => row.request.method)).toEqual(['session/models', 'conversation/checkpointValueRead']);
});
