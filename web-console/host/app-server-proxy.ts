/** Raw WebSocket relay from the WebUI origin to the native App Server endpoint. */
import { connect } from 'node:net';
import type { IncomingMessage } from 'node:http';
import type { Duplex } from 'node:stream';
import { requestAuthority } from './request-authority.ts';

const APP_SERVER_PROTOCOL = 'rustx.app-server.v88';

function offeredProtocols(request: IncomingMessage): string[] {
  const header = request.headers['sec-websocket-protocol'];
  const raw = Array.isArray(header) ? header.join(',') : header;
  return raw ? raw.split(',').map(value => value.trim()) : [];
}

export function appServerUpgrade(nativeEndpoint: string) {
  const native = new URL(nativeEndpoint);
  if (native.protocol !== 'ws:' || native.pathname !== '/' || native.search || native.hash) {
    throw new Error('App Server native endpoint must be a ws:// host:port/ URL');
  }
  const nativeHost = native.hostname.replace(/^\[|\]$/g, '');
  const nativePort = Number(native.port || 80);
  const nativeAuthority = `${native.hostname}:${nativePort}`;

  return (request: IncomingMessage, socket: Duplex, head: Buffer) => {
    if (!offeredProtocols(request).includes(APP_SERVER_PROTOCOL)) return;

    if (request.url !== '/' || !requestAuthority(request.headers.host, request.headers.origin, request.socket.localAddress, true)) {
      socket.write('HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n', () => socket.destroy());
      return;
    }

    const upstream = connect({ host: nativeHost, port: nativePort });
    upstream.on('error', () => socket.destroy());
    socket.on('error', () => upstream.destroy());
    upstream.on('close', () => socket.destroy());
    socket.on('close', () => upstream.destroy());

    upstream.on('connect', () => {
      upstream.write(`${request.method} ${request.url} HTTP/${request.httpVersion}\r\n`);
      for (let index = 0; index < request.rawHeaders.length; index += 2) {
        const name = request.rawHeaders[index];
        const value = name.toLowerCase() === 'host' ? nativeAuthority : request.rawHeaders[index + 1];
        upstream.write(`${name}: ${value}\r\n`);
      }
      upstream.write('\r\n');
      if (head.length > 0) upstream.write(head);
      socket.pipe(upstream);
      upstream.pipe(socket);
    });
  };
}
