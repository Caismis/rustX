import { formatHost, parseIp } from './arguments.ts';

const MAX_LINE = 512;
const LISTENING = 'rustx app-server listening ws://';
const ADDRESS_IN_USE = 'rustx app-server address in use ws://';
const WEBSOCKET_AUTHORITY = /^(\[[0-9a-fA-F:.]+\]|[0-9.]+):(\d+)$/;
const HTTP_AUTHORITY = /^(\[[0-9a-fA-F:.]+\]|[0-9.]+):(\d+)\/$/;

function authority(value: string, pattern: RegExp): { host: string; port: number } | undefined {
  const match = pattern.exec(value);
  if (!match) return undefined;
  const literal = match[1].startsWith('[') ? match[1].slice(1, -1) : match[1];
  const ip = parseIp(literal);
  if (!ip) return undefined;
  const port = Number(match[2]);
  return Number.isInteger(port) && port > 0 && port <= 65535 ? { host: ip.canonical, port } : undefined;
}

function record(line: string, prefix: string): { host: string; port: number } | undefined {
  if (line.length > MAX_LINE) return undefined;
  const body = line.startsWith(prefix) ? line.slice(prefix.length).replace(/\r$/, '') : undefined;
  return body === undefined ? undefined : authority(body, WEBSOCKET_AUTHORITY);
}

/** Native process startup announcement, not an App Server protocol message. */
export function appServerEndpoint(line: string): string | undefined {
  const bound = record(line, LISTENING);
  return bound === undefined ? undefined : `ws://${formatHost(bound.host)}:${bound.port}`;
}

/** Native bind conflict diagnostic, not an App Server protocol message. */
export function appServerAddressInUse(line: string): { host: string; port: number } | undefined {
  return record(line, ADDRESS_IN_USE);
}

/** Carrier readiness announcement over owner IPC: http://<ip-literal>:<port>/ */
export function carrierReadyUrl(value: string): boolean {
  if (value.length > MAX_LINE || !value.startsWith('http://')) return false;
  return authority(value.slice('http://'.length), HTTP_AUTHORITY) !== undefined;
}
