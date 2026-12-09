import { isIP } from 'node:net';
import { isAbsolute, resolve } from 'node:path';

export type Mode = 'app-server' | 'tui' | 'web';
export type Service = 'web' | 'app-server';
export const services: Record<Service, { label: string; flag: string; hostFlag: string; default: number; defaultHost: string }> = {
  web: { label: 'WebUI', flag: '--port', hostFlag: '--host', default: 7217, defaultHost: '127.0.0.1' },
  'app-server': { label: 'App Server', flag: '--app-server-port', hostFlag: '--app-server-host', default: 7218, defaultHost: '127.0.0.1' },
};
const serviceByFlag = new Map(Object.entries(services).map(([service, { flag }]) => [flag, service as Service]));
const serviceByHostFlag = new Map(Object.entries(services).map(([service, { hostFlag }]) => [hostFlag, service as Service]));
export interface Arguments { mode: Mode; binary: string; forwarded: string[]; workspaces: string[]; noOpen: boolean; explicitWebExecution: boolean; remoteWebExecution: boolean; ports: Record<Service, number>; hosts: Record<Service, string> }
export interface ParsedIp { canonical: string; family: 4 | 6; loopback: boolean; wildcard: boolean; linkLocal: boolean }

/** One canonical IP literal: IPv4-mapped IPv6 becomes its IPv4, IPv6 is compressed. */
export function parseIp(value: string): ParsedIp | undefined {
  const family = isIP(value);
  if (family === 0 || value.includes('%')) return undefined;
  if (family === 4) return ipv4(value);
  const canonical = new URL(`http://[${value}]/`).hostname.slice(1, -1);
  const mapped = /^::ffff:([0-9a-f]{1,4}):([0-9a-f]{1,4})$/.exec(canonical);
  if (mapped) {
    const high = parseInt(mapped[1], 16), low = parseInt(mapped[2], 16);
    return ipv4(`${high >> 8}.${high & 0xff}.${low >> 8}.${low & 0xff}`);
  }
  const first = parseInt(canonical.split(':')[0] || '0', 16);
  return { canonical, family: 6, loopback: canonical === '::1', wildcard: canonical === '::', linkLocal: first >= 0xfe80 && first <= 0xfebf };
}

function ipv4(canonical: string): ParsedIp {
  return { canonical, family: 4, loopback: /^127\./.test(canonical), wildcard: canonical === '0.0.0.0', linkLocal: /^169\.254\./.test(canonical) };
}

export function formatHost(host: string): string {
  return parseIp(host)?.family === 6 ? `[${host}]` : host;
}

export function isLoopbackHost(host: string): boolean {
  return parseIp(host)?.loopback ?? false;
}

export function isWildcardHost(host: string): boolean {
  return parseIp(host)?.wildcard ?? false;
}

function parsePort(flag: string, value: string): number {
  if (!/^\d+$/.test(value)) throw new Error(`${flag} requires a decimal port`);
  const port = Number(value);
  if (port !== 0 && (port < 1024 || port > 65535)) throw new Error(`${flag} must be 0 or between 1024 and 65535`);
  return port;
}

function parseHost(flag: string, value: string): string {
  const ip = parseIp(value);
  if (!ip) throw new Error(`${flag} requires an IP address`);
  return ip.canonical;
}

/** Only composition options are consumed. Native/TUI parsers validate their own grammar. */
export function parseArguments(argv: readonly string[], root: string): Arguments {
  const [mode, ...input] = argv;
  if (mode !== 'app-server' && mode !== 'tui' && mode !== 'web') throw new Error('Expected app-server, tui, or web');
  if (input[0] === '--') input.shift(); // pnpm run's separator
  let binary: string | undefined;
  let noOpen = false, explicitWebExecution = false, remoteWebExecution = false;
  const forwarded: string[] = [], workspaces: string[] = [];
  const ports: Record<Service, number> = { web: services.web.default, 'app-server': services['app-server'].default };
  const hosts: Record<Service, string> = { web: services.web.defaultHost, 'app-server': services['app-server'].defaultHost };
  const selected = new Set<string>();
  for (let i = 0; i < input.length; i++) {
    const flag = input[i];
    const separator = flag.indexOf('=');
    const name = separator === -1 ? flag : flag.slice(0, separator);
    const service = mode === 'web' ? serviceByFlag.get(name) : undefined;
    const hostService = mode === 'web' ? serviceByHostFlag.get(name) : undefined;
    if (service || hostService) {
      if (selected.has(name)) throw new Error(`Duplicate ${name}`);
      selected.add(name);
      let value = separator === -1 ? undefined : flag.slice(separator + 1);
      if (value === undefined) {
        value = input[++i];
        if (!value || value.startsWith('--')) throw new Error(`${name} requires a value`);
      }
      if (service) ports[service] = parsePort(name, value);
      else hosts[hostService!] = parseHost(name, value);
    } else if (mode === 'web' && flag === '--no-open') { noOpen = true; }
    else if (flag === '--binary' || (mode === 'web' && flag === '--workspace')) {
      const value = input[++i];
      if (!value || value.startsWith('--')) throw new Error(`${flag} requires a value`);
      if (flag === '--binary') {
        if (binary !== undefined) throw new Error('Duplicate --binary');
        binary = resolve(value);
      } else {
        if (!isAbsolute(value)) throw new Error('--workspace requires an absolute root');
        workspaces.push(value);
      }
    } else {
      if (mode === 'web') {
        if (['--listen', '--token-file', '--product-host-token-file'].includes(name)) throw new Error(`${name} is owned by the Web composition`);
        if (name === '--execution-ws-listen') remoteWebExecution = true;
        if (['--local-session-root', '--local-execution-workspace', '--execution-workspace', '--execution-session'].includes(name)) explicitWebExecution = true;
      }
      forwarded.push(flag);
      // Native App Server options are pairs. Preserve opaque values even when
      // they happen to spell a launcher flag; do not reinterpret native syntax.
      if (mode !== 'tui' && !(mode === 'web' && flag.includes('=')) && i + 1 < input.length) forwarded.push(input[++i]);
    }
  }
  return { mode, binary: binary ?? resolve(root, 'target/debug/rustx'), forwarded, workspaces, noOpen, explicitWebExecution, remoteWebExecution, ports, hosts };
}
