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

function host(header: string): { name: string; port: string } | undefined {
  if (header.endsWith(':')) return undefined;
  let url: URL;
  try { url = new URL(`http://${header}`); } catch { return undefined; }
  if (url.username || url.password || url.pathname !== '/' || url.search || url.hash) return undefined;
  return { name: url.hostname.startsWith('[') ? url.hostname.slice(1, -1) : url.hostname, port: url.port };
}

/** The Origin names this socket's authority. A TLS-terminating proxy keeps
 * Host, so https and http Origins compare by host[:port] alone. */
function origin(value: string, target: { name: string; port: string }): boolean {
  let url: URL;
  try { url = new URL(value); } catch { return false; }
  if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password || url.pathname !== '/' || url.search || url.hash) return false;
  const name = url.hostname.startsWith('[') ? url.hostname.slice(1, -1) : url.hostname;
  if ((ipLiteral(name) ?? name) !== target.name) return false;
  const implied = url.protocol === 'https:' ? '443' : '80';
  return target.port === url.port
    || (target.port === '' ? url.port === '' || url.port === implied : url.port === '' && target.port === implied);
}

/**
 * Returns the canonical `host[:port]` of the Host header when the Host names
 * this socket, otherwise undefined. `Origin`, when present or required, must
 * name the same authority. Ports are deliberately not compared for the
 * socket: SSH forwarding may publish a different local port. The returned
 * authority carries no scheme, so a browser session proof minted by the GET
 * exchange (no Origin) validates behind an https Origin too.
 */
export function requestAuthority(hostHeader: string | undefined, originHeader: string | undefined, localAddress: string | undefined, requireOrigin = false): string | undefined {
  if (!hostHeader || !localAddress) return undefined;
  const target = host(hostHeader);
  const local = ipLiteral(localAddress);
  if (!target || !local) return undefined;
  const name = ipLiteral(target.name);
  if (name === undefined ? !(target.name === 'localhost' && loopback(local)) : name !== local && !(loopback(local) && ['127.0.0.1', '::1'].includes(name))) return undefined;
  if (originHeader === undefined ? requireOrigin : !origin(originHeader, { name: name ?? target.name, port: target.port })) return undefined;
  const canonical = (name ?? target.name).includes(':') ? `[${name}]` : name ?? target.name;
  return target.port ? `${canonical}:${target.port}` : canonical;
}
