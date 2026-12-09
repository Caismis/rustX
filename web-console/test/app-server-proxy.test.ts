import { createHash } from 'node:crypto';
import { createServer, type IncomingMessage, type Server } from 'node:http';
import { connect, type Socket } from 'node:net';
import { afterEach, expect, it } from 'vitest';
import { appServerUpgrade } from '../host/app-server-proxy.ts';

const servers: Server[] = [];
const clients: Socket[] = [];
const connections: Socket[] = [];

afterEach(async () => {
  for (const socket of clients.splice(0)) socket.destroy();
  for (const socket of connections.splice(0)) socket.destroy();
  for (const server of servers.splice(0)) {
    server.closeAllConnections();
    await new Promise<void>(resolve => server.close(() => resolve()));
  }
});

async function listenAt(server: Server, host: string): Promise<number> {
  servers.push(server);
  server.on('connection', socket => connections.push(socket));
  await new Promise<void>((resolve, reject) => { server.once('error', reject); server.listen(0, host, resolve); });
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('Test server has no port');
  return address.port;
}
const listen = (server: Server) => listenAt(server, '127.0.0.1');

function nativeAppServer() {
  const upgrades: IncomingMessage[] = [];
  const server = createServer();
  server.on('upgrade', (request, socket) => {
    upgrades.push(request);
    const accept = createHash('sha1')
      .update(`${request.headers['sec-websocket-key']}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
      .digest('base64');
    socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\nSec-WebSocket-Protocol: rustx.app-server.v88\r\n\r\n`);
    socket.on('data', data => socket.write(data));
  });
  return { server, upgrades };
}

function webServer(nativeEndpoint: string, fallback?: (request: IncomingMessage, socket: Socket) => void) {
  const server = createServer();
  server.on('upgrade', appServerUpgrade(nativeEndpoint));
  if (fallback) server.on('upgrade', fallback);
  return server;
}

interface Attempt {
  path?: string;
  host: string;
  origin?: string;
  protocols: string;
  payload?: string;
}

function attempt(port: number, request: Attempt, host = '127.0.0.1'): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    const socket = connect(port, host);
    clients.push(socket);
    let received = Buffer.alloc(0);
    let sent = false;
    const finish = () => { socket.destroy(); resolve(received); };
    socket.on('error', reject);
    socket.on('close', () => resolve(received));
    socket.on('data', chunk => {
      received = Buffer.concat([received, chunk]);
      if (request.payload && !sent && received.includes('\r\n\r\n')) {
        sent = true;
        socket.write(request.payload);
      }
      if (received.includes('\r\n\r\n') && (!request.payload || received.includes(request.payload))) finish();
    });
    socket.on('connect', () => {
      const lines = [
        `GET ${request.path ?? '/'} HTTP/1.1`,
        `Host: ${request.host}`,
        'Upgrade: websocket',
        'Connection: Upgrade',
        'Sec-WebSocket-Key: dGVzdC1rZXktMTIzNDU2Nzg=',
        'Sec-WebSocket-Version: 13',
        `Sec-WebSocket-Protocol: ${request.protocols}`,
      ];
      if (request.origin !== undefined) lines.push(`Origin: ${request.origin}`);
      socket.write(`${lines.join('\r\n')}\r\n\r\n`);
    });
  });
}

it('relays a claimed same-origin upgrade to the native App Server and rewrites Host', async () => {
  const native = nativeAppServer();
  const nativePort = await listen(native.server);
  const webPort = await listen(webServer(`ws://127.0.0.1:${nativePort}/`));
  const protocols = 'rustx.app-server.v88, rustx-token.dGVzdC10b2tlbg';
  const response = (await attempt(webPort, {
    host: `127.0.0.1:${webPort}`, origin: `http://127.0.0.1:${webPort}`, protocols, payload: 'proxy-echo-bytes',
  })).toString();

  expect(response).toMatch(/^HTTP\/1\.1 101/);
  expect(response).toContain('proxy-echo-bytes');
  expect(native.upgrades).toHaveLength(1);
  expect(native.upgrades[0].method).toBe('GET');
  expect(native.upgrades[0].url).toBe('/');
  expect(native.upgrades[0].headers.host).toBe(`127.0.0.1:${nativePort}`);
  expect(native.upgrades[0].headers['sec-websocket-protocol']).toBe(protocols);
});

it('refuses claimed upgrades without the exact same origin, Host, and root path', async () => {
  const native = nativeAppServer();
  const nativePort = await listen(native.server);
  const webPort = await listen(webServer(`ws://127.0.0.1:${nativePort}/`));
  const host = `127.0.0.1:${webPort}`, origin = `http://127.0.0.1:${webPort}`, protocols = 'rustx.app-server.v88';
  const attempts: Attempt[] = [
    { host, origin: 'http://evil.example', protocols },
    { host, protocols },
    { host: 'evil.example', origin, protocols },
    { path: '/x', host, origin, protocols },
  ];
  for (const request of attempts) expect((await attempt(webPort, request)).toString()).toContain('403 Forbidden');
  expect(native.upgrades).toHaveLength(0);
});

it('accepts an IPv6 loopback Host and connects to the bracketed native endpoint', async () => {
  const native = nativeAppServer();
  let nativePort: number;
  try { nativePort = await listenAt(native.server, '::1'); } catch { return; }
  const webPort = await listen(webServer(`ws://[::1]:${nativePort}/`));
  const authority = `[::1]:${webPort}`;
  const response = (await attempt(webPort, {
    host: authority, origin: `http://${authority}`, protocols: 'rustx.app-server.v88', payload: 'ipv6-echo',
  })).toString();
  expect(response).toMatch(/^HTTP\/1\.1 101/);
  expect(response).toContain('ipv6-echo');
  expect(native.upgrades).toHaveLength(1);
  expect(native.upgrades[0].headers.host).toBe(`[::1]:${nativePort}`);
});

it('canonicalizes Host and Origin before relaying and rejects bracketed IPv4', async () => {
  const native = nativeAppServer();
  const nativePort = await listen(native.server);
  const webPort = await listen(webServer(`ws://127.0.0.1:${nativePort}/`));
  const rejected = await attempt(webPort, {
    host: `[127.0.0.1]:${webPort}`, origin: `http://127.0.0.1:${webPort}`, protocols: 'rustx.app-server.v88',
  });
  expect(rejected.toString()).toContain('403 Forbidden');
  const accepted = await attempt(webPort, {
    host: '127.0.0.1:80', origin: 'http://127.0.0.1:80', protocols: 'rustx.app-server.v88', payload: 'canonical-echo',
  });
  expect(accepted.toString()).toMatch(/^HTTP\/1\.1 101/);
  expect(accepted.toString()).toContain('canonical-echo');
  expect(native.upgrades).toHaveLength(1);
  expect(native.upgrades[0].headers.origin).toBe('http://127.0.0.1');
});

it('accepts an expanded IPv6 Host on a ::1 socket', async () => {
  const native = nativeAppServer();
  let nativePort: number;
  try { nativePort = await listenAt(native.server, '::1'); } catch { return; }
  let webPort: number;
  try { webPort = await listenAt(webServer(`ws://[::1]:${nativePort}/`), '::1'); } catch { return; }
  const expanded = `[0:0:0:0:0:0:0:1]:${webPort}`;
  const response = (await attempt(webPort, {
    host: expanded, origin: `http://${expanded}`, protocols: 'rustx.app-server.v88', payload: 'expanded-echo',
  }, '::1')).toString();
  expect(response).toMatch(/^HTTP\/1\.1 101/);
  expect(response).toContain('expanded-echo');
  expect(native.upgrades).toHaveLength(1);
});

it('leaves upgrades without the App Server subprotocol to the carrier', async () => {
  const native = nativeAppServer();
  const nativePort = await listen(native.server);
  const webPort = await listen(webServer(`ws://127.0.0.1:${nativePort}/`, (_request, socket) => {
    socket.end('HTTP/1.1 418 Vite HMR\r\nConnection: close\r\n\r\n');
  }));
  const response = (await attempt(webPort, {
    host: `127.0.0.1:${webPort}`, origin: `http://127.0.0.1:${webPort}`, protocols: 'vite-hmr',
  })).toString();

  expect(response).toContain('418 Vite HMR');
  expect(native.upgrades).toHaveLength(0);
});