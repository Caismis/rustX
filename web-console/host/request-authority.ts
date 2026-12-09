/** Exact browser authority for carrier requests: an IP literal for this socket, never a DNS name. */
import { isIP } from 'node:net';

/** Canonical IP literal: IPv4-mapped IPv6 becomes its IPv4, IPv6 is compressed. */
function ipLiteral(value: string): string | undefined {
  if (isIP(value) === 4) return value;
  if (isIP(value) !== 6) return undefined;
  const canonical = new URL(`http://[${value}]/`).hostname.slice(1, -1);
  const mapped = /^::ffff:([0-9a-f]{1,4}):([0-9a-f]{1,4})$/.exec(canonical);
  if (!mapped) return canonical;
  const high = parseInt(mapped[1], 16), low = parseInt(mapped[2], 16);
  return `${high >> 8}.${high & 0xff}.${low >> 8}.${low & 0xff}`;
}

function loopback(value: string): boolean {
  return value === '::1' || /^127\./.test(value);
}

function host(header: string): { name: string; origin: string } | undefined {
  if (header.endsWith(':')) return undefined;
  let url: URL;
  try { url = new URL(`http://${header}`); } catch { return undefined; }
  if (url.username || url.password || url.pathname !== '/' || url.search || url.hash) return undefined;
  return { name: url.hostname.startsWith('[') ? url.hostname.slice(1, -1) : url.hostname, origin: url.origin };
}

function origin(value: string, expected: string): boolean {
  let url: URL;
  try { url = new URL(value); } catch { return false; }
  return url.protocol === 'http:' && !url.username && !url.password && url.pathname === '/' && !url.search && !url.hash
    && url.origin === expected;
}

/**
 * Returns the canonical origin `http://<Host header>` when the Host names this
 * socket, otherwise undefined. `Origin`, when present or required, must name
 * the same canonical origin. Ports are deliberately not compared for the
 * socket: SSH forwarding may publish a different local port.
 */
export function requestAuthority(hostHeader: string | undefined, originHeader: string | undefined, localAddress: string | undefined, requireOrigin = false): string | undefined {
  if (!hostHeader || !localAddress) return undefined;
  const target = host(hostHeader);
  const local = ipLiteral(localAddress);
  if (!target || !local) return undefined;
  const name = ipLiteral(target.name);
  if (name === undefined ? !(target.name === 'localhost' && loopback(local)) : name !== local && !(loopback(local) && ['127.0.0.1', '::1'].includes(name))) return undefined;
  if (originHeader === undefined) return requireOrigin ? undefined : target.origin;
  return origin(originHeader, target.origin) ? target.origin : undefined;
}
