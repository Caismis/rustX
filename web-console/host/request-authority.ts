/** Exact browser authority for carrier requests: an IP literal for this socket, never a DNS name. */
import { isIP } from 'node:net';

function hostname(header: string): string | undefined {
  let value: string, rest: string;
  if (header.startsWith('[')) {
    const end = header.indexOf(']');
    if (end === -1) return undefined;
    value = header.slice(1, end);
    rest = header.slice(end + 1);
  } else {
    const separator = header.lastIndexOf(':');
    if (separator === -1) { value = header; rest = ''; }
    else {
      if (header.indexOf(':') !== separator) return undefined; // unbracketed IPv6
      value = header.slice(0, separator);
      rest = header.slice(separator);
    }
  }
  if (!value) return undefined;
  if (rest !== '') {
    const port = /^:(\d+)$/.exec(rest);
    if (!port || Number(port[1]) > 65535) return undefined;
  }
  return value.toLowerCase();
}

function address(value: string): string {
  const mapped = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/i.exec(value);
  return (mapped ? mapped[1] : value).toLowerCase();
}

function loopback(value: string): boolean {
  return value === '::1' || /^127\./.test(value);
}

/**
 * Returns the exact origin `http://<Host header>` when the Host names this
 * socket, otherwise undefined. `Origin`, when present or required, must match
 * byte for byte. Ports are deliberately not compared: SSH forwarding may
 * publish a different local port.
 */
export function requestAuthority(hostHeader: string | undefined, originHeader: string | undefined, localAddress: string | undefined, requireOrigin = false): string | undefined {
  if (!hostHeader || !localAddress) return undefined;
  const name = hostname(hostHeader);
  if (!name) return undefined;
  const local = address(localAddress);
  if (isIP(name) === 0) {
    if (name !== 'localhost' || !loopback(local)) return undefined;
  } else {
    const normalized = address(name);
    if (normalized !== local && !(loopback(local) && ['localhost', '127.0.0.1', '::1'].includes(normalized))) return undefined;
  }
  const origin = `http://${hostHeader}`;
  if (originHeader === undefined ? requireOrigin : originHeader !== origin) return undefined;
  return origin;
}
