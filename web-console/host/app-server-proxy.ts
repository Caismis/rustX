/** Raw browser relay from the WebUI origin to the native App Server endpoint. */
import { request as httpRequest } from 'node:http';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { connect } from 'node:net';
import { pipeline } from 'node:stream/promises';
import type { Duplex } from 'node:stream';
import { requestAuthority } from './request-authority.ts';

const APP_SERVER_PROTOCOL = 'rustx.app-server.v88';
const UPLOAD_PROTOCOL = 'rustx.session-upload.v1';
const UPLOAD_PATH = /^\/session-upload\/[A-Za-z0-9_-]{43}$/;
const ARCHIVE_PATH = /^\/session-archive\/[A-Za-z0-9_-]{43}$/;
const HOP_BY_HOP = new Set(['connection', 'keep-alive', 'proxy-authenticate', 'proxy-authorization', 'te', 'trailer', 'transfer-encoding', 'upgrade']);

function offeredProtocols(request: IncomingMessage): string[] {
  const header = request.headers['sec-websocket-protocol'];
  const raw = Array.isArray(header) ? header.join(',') : header;
  return raw ? raw.split(',').map(value => value.trim()) : [];
}

function nativeTarget(nativeEndpoint: string) {
  const native = new URL(nativeEndpoint);
  if (native.protocol !== 'ws:' || native.pathname !== '/' || native.search || native.hash) {
    throw new Error('App Server native endpoint must be a ws:// host:port/ URL');
  }
  const port = Number(native.port || 80);
  return { host: native.hostname.replace(/^\[|\]$/g, ''), port, authority: `${native.hostname}:${port}` };
}

/** Claims an App Server or upload WebSocket for the native endpoint and returns
 * whether it did; an unclaimed upgrade belongs to the carrier. */
export function appServerUpgrade(nativeEndpoint: string) {
  const native = nativeTarget(nativeEndpoint);

  return (request: IncomingMessage, socket: Duplex, head: Buffer): boolean => {
    const protocols = offeredProtocols(request);
    const appServer = protocols.includes(APP_SERVER_PROTOCOL);
    const upload = protocols.includes(UPLOAD_PROTOCOL) && UPLOAD_PATH.test(request.url ?? '');
    if (!appServer && !upload) return false;

    const authority = requestAuthority(request.headers.host, request.headers.origin, request.socket.localAddress, true);
    if ((appServer && request.url !== '/') || !authority) {
      socket.write('HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n', () => socket.destroy());
      return true;
    }

    const upstream = connect({ host: native.host, port: native.port });
    upstream.on('error', () => socket.destroy());
    socket.on('error', () => upstream.destroy());
    upstream.on('close', () => socket.destroy());
    socket.on('close', () => upstream.destroy());

    upstream.on('connect', () => {
      upstream.write(`${request.method} ${request.url} HTTP/${request.httpVersion}\r\n`);
      for (let index = 0; index < request.rawHeaders.length; index += 2) {
        const name = request.rawHeaders[index].toLowerCase();
        const value = name === 'host' ? native.authority : name === 'origin' ? `http://${native.authority}` : request.rawHeaders[index + 1];
        upstream.write(`${request.rawHeaders[index]}: ${value}\r\n`);
      }
      upstream.write('\r\n');
      if (head.length > 0) upstream.write(head);
      socket.pipe(upstream);
      upstream.pipe(socket);
    });
    return true;
  };
}

/** Carrier upgrade listener that owns every upgrade: an unclaimed socket is
 * destroyed instead of left half-open. The Vite carrier keeps its own HMR. */
export function exclusiveAppServerUpgrade(nativeEndpoint: string) {
  const upgrade = appServerUpgrade(nativeEndpoint);
  return (request: IncomingMessage, socket: Duplex, head: Buffer): void => { if (!upgrade(request, socket, head)) socket.destroy(); };
}

/** Proxies the archive capability GET/HEAD to the native endpoint without
 * buffering; every other request continues down the carrier chain. */
export function appServerArchive(nativeEndpoint: string) {
  const native = nativeTarget(nativeEndpoint);

  return (request: IncomingMessage, response: ServerResponse, next: () => void): void => {
    const path = request.url ?? '';
    if (!ARCHIVE_PATH.test(path) || (request.method !== 'GET' && request.method !== 'HEAD')) return next();
    if (!requestAuthority(request.headers.host, request.headers.origin, request.socket.localAddress)) {
      response.writeHead(403, { Connection: 'close' }).end();
      return;
    }

    const upstream = httpRequest({ host: native.host, port: native.port, path, method: request.method, headers: { ...request.headers, host: native.authority } });
    upstream.on('response', proxy => {
      response.writeHead(proxy.statusCode ?? 502, Object.fromEntries(Object.entries(proxy.headers).filter(([name]) => !HOP_BY_HOP.has(name))));
      void pipeline(proxy, response).catch(() => response.destroy());
    });
    upstream.on('error', () => response.destroy());
    request.pipe(upstream);
  };
}
