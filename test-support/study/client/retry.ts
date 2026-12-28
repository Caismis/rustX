import { expect, it } from 'vitest';
import { Server, snapshot } from './fixture';

it.each([1, 2])('retry C reaches the wire with %i outstanding releases', async count => {
  const server = new Server();
  server.snapshots.set('C', snapshot('C'));
  await server.attached('A', 'B', 'C');
  server.held.add('session/detach');
  const pending = Promise.allSettled(['A', 'B'].slice(0, count).map(id => server.client.release(id)));
  try {
    await server.waitFor('session/detach', 1);
    await server.client.retryInitialization('C');
    const retry = await server.waitFor('session/retryInitialization', 1);
    expect(retry.params).toMatchObject({ session_id: 'C' });
  } finally {
    server.client.disconnect();
    await pending;
  }
});
