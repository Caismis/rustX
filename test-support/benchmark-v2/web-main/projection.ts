import { expect, it } from 'vitest';
import { Server, checkpoint, snapshot } from './fixture';
import { traceRecord } from './trace-fixture';

it('publishes authoritative records for an empty live trace', async () => {
  const server = new Server();
  try {
    server.snapshots.set('A', { ...snapshot(), trace: { records: [], next_cursor: null } });
    await server.attached('A');
    const trace = () => server.client.getSnapshot().views.A.trace;
    expect(trace()?.page).toMatchObject({ records: [], next_cursor: null });
    server.handlers.set('session/trace', () => ({
      type: 'trace', refreshed: 0,
      page: {
        read_cut: checkpoint(server.snapshots.get('A')!).read_cut,
        records: [traceRecord(1), traceRecord(2)], next_cursor: null,
      },
    }));
    await server.client.loadInitialTrace('A');
    expect(trace()?.error).toBeUndefined();
    expect(trace()?.loading).not.toBe(true);
    expect(trace()?.page.records.map(record => record.id), 'authoritative records missing').toEqual(['trace:1', 'trace:2']);
  } finally {
    server.client.disconnect();
  }
});
