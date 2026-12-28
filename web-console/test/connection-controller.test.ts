import { expect, it, vi } from 'vitest';
import { ConnectionController } from '../src/connection/controller';
import { Server, TOKEN, endpoint } from './fixture';
function bootstrap() { return Promise.resolve(new Response(JSON.stringify({ connectionMode: 'local', appServerEndpoint: endpoint, appServerTransportToken: TOKEN }), { headers: { 'content-type': 'application/json' } })); }
it('local bootstrap is the only local material source; no remembered remote fallback', async () => {
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: 'wss://remembered.example/' }));
  const server = new Server(), fetcher = vi.fn(bootstrap), owner = new ConnectionController(server.client, fetcher);
  await owner.start(); expect(server.sockets).toHaveLength(1);
  await owner.reconnect(); expect(server.sockets).toHaveLength(2); expect(server.sockets[0].closed).toBe(true);
  await owner.disconnect();
  fetcher.mockRejectedValueOnce(Error('offline'));
  await owner.reconnect();
  expect(owner.getSnapshot().mode).toBe('local'); expect(server.sockets).toHaveLength(2);
  expect(owner.getSnapshot().error).toEqual({ key: 'settings:connection.local-unavailable', params: undefined });
});
it('selecting Remote only opens material entry; ownership commits after exactly one close', async () => {
  const server = new Server(), fetcher = vi.fn(bootstrap), owner = new ConnectionController(server.client, fetcher);
  await owner.start();
  const old = server.socket, close = vi.spyOn(old, 'close').mockImplementation(() => {});
  await owner.select('remote');
  expect(owner.getSnapshot().mode).toBe('local'); expect(close).not.toHaveBeenCalled();
  expect(owner.getSnapshot().selectedMode).toBe('remote');
  const connecting = owner.connectRemote('wss://remote.example/', TOKEN);
  expect(owner.getSnapshot().mode).toBe('local'); expect(close).toHaveBeenCalledTimes(1);
  expect(server.sockets).toHaveLength(1);
  old.onclose?.(new CloseEvent('close')); await connecting;
  expect(owner.getSnapshot().mode).toBe('remote'); expect(server.sockets).toHaveLength(2);
  const remote = server.socket, remoteClose = vi.spyOn(remote, 'close');
  await owner.select('local');
  expect(fetcher).toHaveBeenCalledTimes(2); expect(server.sockets).toHaveLength(3);
  expect(remoteClose).toHaveBeenCalledTimes(1); expect(owner.getSnapshot().mode).toBe('local');
  await owner.disconnect();
});
it('invalid remote inputs use client validation and never activate local mode', async () => {
  const server = new Server(), fetcher = vi.fn(bootstrap), owner = new ConnectionController(server.client, fetcher);
  await owner.select('remote');
  for (const url of ['http://example.com/', 'ws://user:pass@example.com/', 'wss://example.com/path', 'ws://example.com/?token=x', 'ws://example.com/#x']) await owner.connectRemote(url, TOKEN);
  await owner.connectRemote(endpoint, 'bad token');
  expect(server.sockets).toHaveLength(0); expect(fetcher).not.toHaveBeenCalled(); expect(owner.getSnapshot().mode).toBe('local');
  await owner.connectRemote('wss://remote.example/', TOKEN); expect(server.sockets).toHaveLength(1);
  expect(JSON.stringify({ ...localStorage })).not.toContain(TOKEN); expect(JSON.stringify({ ...sessionStorage })).not.toContain(TOKEN);
  await owner.disconnect();
});
it('late bootstrap cannot replace an explicitly selected remote connection', async () => {
  let release!: (response: Response) => void;
  const server = new Server(), owner = new ConnectionController(server.client, () => new Promise(resolve => { release = resolve; }));
  const starting = owner.start(); await owner.select('remote'); await owner.connectRemote(endpoint, TOKEN);
  release(await bootstrap()); await starting;
  expect(server.sockets).toHaveLength(1); expect(owner.getSnapshot().mode).toBe('remote'); await owner.disconnect();
});
it('competing replacements behind one close barrier create only the newest socket', async () => {
  const server = new Server(); await server.connect();
  const old = server.socket, close = vi.spyOn(old, 'close').mockImplementation(() => {});
  const first = server.client.connect('wss://first.example/', TOKEN, 'replace-authority');
  const second = server.client.connect('wss://second.example/', TOKEN, 'replace-authority');
  expect(server.sockets).toHaveLength(1); expect(close).toHaveBeenCalledTimes(1);
  old.onclose?.(new CloseEvent('close')); await Promise.all([first, second]);
  expect(server.sockets).toHaveLength(2); expect(server.client.getSnapshot().endpoint).toBe('wss://second.example/');
  await server.client.disconnect();
});

it('invalid replacement material leaves the active Local connection untouched', async () => {
  const server = new Server(), owner = new ConnectionController(server.client, bootstrap);
  await owner.start(); await owner.select('remote');
  const before = server.client.getSnapshot(), close = vi.spyOn(server.socket, 'close');
  await owner.connectRemote('https://remote.example/', TOKEN);
  expect(owner.getSnapshot().error).toContain('Use a ws://');
  await owner.connectRemote('wss://remote.example/', 'bad token');
  expect(owner.getSnapshot().error).toContain('bearer token');
  expect(close).not.toHaveBeenCalled(); expect(server.sockets).toHaveLength(1);
  expect(server.client.getSnapshot()).toBe(before); expect(owner.getSnapshot().mode).toBe('local');
  await server.client.listSessions(); await owner.disconnect();
});

it('local mode dials the Web carrier while retaining the bootstrap authority', async () => {
  const server = new Server(), fetcher = vi.fn(bootstrap), owner = new ConnectionController(server.client, fetcher);
  await owner.start();
  expect(server.dials).toEqual([`ws://${location.host}/`]);
  expect(server.client.getSnapshot().endpoint).toBe(endpoint);
  await owner.disconnect();
});
it('local mode dials wss behind a TLS page and ws on a plaintext page', async () => {
  const host = location.host;
  for (const [protocol, scheme] of [['https:', 'wss'], ['http:', 'ws']] as const) {
    vi.stubGlobal('location', { host, protocol, href: `${protocol}//${host}/`, origin: `${protocol}//${host}` });
    const server = new Server(), owner = new ConnectionController(server.client, bootstrap);
    await owner.start();
    expect(server.dials).toEqual([`${scheme}://${host}/`]);
    expect(server.client.getSnapshot().endpoint).toBe(endpoint);
    await owner.disconnect();
    vi.unstubAllGlobals();
  }
});
it('remote mode dials its exact endpoint', async () => {
  const server = new Server(), owner = new ConnectionController(server.client, bootstrap);
  await owner.connectRemote('wss://remote.example/', TOKEN);
  expect(server.dials).toEqual(['wss://remote.example/']);
  expect(server.client.getSnapshot().endpoint).toBe('wss://remote.example/');
  await owner.disconnect();
});
it('keeps the ordinary credential through reconnect', async () => {
  const server = new Server(), connect = vi.spyOn(server.client, 'connect'), owner = new ConnectionController(server.client, bootstrap);
  await owner.connectRemote(endpoint, TOKEN);
  expect(connect.mock.calls.at(-1)?.[1]).toBe(TOKEN);
  await owner.reconnect();
  expect(connect.mock.calls.at(-1)?.[1]).toBe(TOKEN);
  await owner.disconnect();
});

it('reacquires local material after an outage, backs off on server failure and stops on auth refusal', async () => {
  const server = new Server(), fetcher = vi.fn(bootstrap), owner = new ConnectionController(server.client, fetcher);
  await owner.start();
  vi.useFakeTimers();
  try {
    fetcher.mockResolvedValueOnce(new Response(null, { status: 503 }));
    server.socket.close();
    await vi.advanceTimersByTimeAsync(2999);
    expect(fetcher).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(1);
    expect(server.sockets).toHaveLength(2);
    expect(server.client.getSnapshot().connection).toBe('connected');
    server.socket.onclose?.(new CloseEvent('close', { code: 1008 }));
    await vi.advanceTimersByTimeAsync(60_000);
    expect(fetcher).toHaveBeenCalledTimes(3);
  } finally { await owner.disconnect(); vi.useRealTimers(); }
});

it('reconnects a wanted session exactly once and cancels a pending retry on disconnect', async () => {
  const s = new Server(), owner = new ConnectionController(s.client);
  await owner.connectRemote(endpoint, TOKEN);
  await s.client.attach('A');
  vi.useFakeTimers();
  try {
    s.socket.close();
    await vi.advanceTimersByTimeAsync(1000);
    expect(s.client.getSnapshot().views.A.observationState).toBe('following');
    expect(s.sockets).toHaveLength(2);
    expect(s.requests.filter(row => row.request.method === 'session/subscribe')).toHaveLength(2);
    s.socket.close();
    await owner.disconnect();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(s.sockets).toHaveLength(2);
  } finally { await owner.disconnect(); vi.useRealTimers(); }
});

it.each([1008, 1006, undefined])('waits for close classification after a queued read encounters a closing socket (code %s)', async code => {
  const server = new Server(), owner = new ConnectionController(server.client);
  await owner.connectRemote(endpoint, TOKEN);
  vi.useFakeTimers();
  try {
    const socket = server.socket;
    server.held.add('thread/loaded/list');
    const reads = Promise.allSettled(Array.from({ length: 3 }, () =>
      server.client.request({ method: 'thread/loaded/list', params: { offset: 0, limit: 10 } }, 'loaded_threads')));
    const sent = () => socket.requests.filter(request => request.method === 'thread/loaded/list');
    expect(sent()).toHaveLength(2);
    socket.readyState = 2;
    socket.success(sent()[0], { type: 'loaded_threads', data: [] });
    expect(sent()).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(2000);
    expect(server.sockets).toHaveLength(1);
    socket.readyState = 3;
    if (code !== undefined) socket.onclose?.(new CloseEvent('close', { code }));
    await vi.advanceTimersByTimeAsync(60_000);
    expect(server.sockets).toHaveLength(code === 1008 ? 1 : 2);
    expect((await reads)[2]).toMatchObject({ status: 'rejected', reason: { reason: 'offline' } });
  } finally { await owner.disconnect(); vi.useRealTimers(); }
});

it('distinguishes expired browser authorization and clears the warning after reconnect', async () => {
  const server = new Server(), fetcher = vi.fn(bootstrap), owner = new ConnectionController(server.client, fetcher);
  fetcher.mockResolvedValueOnce(new Response(null, { status: 401 }));
  await owner.start();
  expect(owner.getSnapshot().error).toMatchObject({ key: 'settings:connection.auth-required' });
  await owner.reconnect();
  expect(owner.getSnapshot().error).toBeUndefined();
  await owner.disconnect();
});
