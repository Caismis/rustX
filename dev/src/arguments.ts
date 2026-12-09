import { isAbsolute, resolve } from 'node:path';

export type Mode = 'app-server' | 'tui' | 'web';
export type Service = 'web' | 'app-server';
export const services: Record<Service, { label: string; flag: string; default: number }> = {
  web: { label: 'WebUI', flag: '--port', default: 7217 },
  'app-server': { label: 'App Server', flag: '--app-server-port', default: 7218 },
};
const serviceByFlag = new Map(Object.entries(services).map(([service, { flag }]) => [flag, service as Service]));
export interface Arguments { mode: Mode; binary: string; forwarded: string[]; workspaces: string[]; noOpen: boolean; explicitWebExecution: boolean; ports: Record<Service, number> }

function parsePort(flag: string, value: string): number {
  if (!/^\d+$/.test(value)) throw new Error(`${flag} requires a decimal port`);
  const port = Number(value);
  if (port !== 0 && (port < 1024 || port > 65535)) throw new Error(`${flag} must be 0 or between 1024 and 65535`);
  return port;
}

/** Only composition options are consumed. Native/TUI parsers validate their own grammar. */
export function parseArguments(argv: readonly string[], root: string): Arguments {
  const [mode, ...input] = argv;
  if (mode !== 'app-server' && mode !== 'tui' && mode !== 'web') throw new Error('Expected app-server, tui, or web');
  if (input[0] === '--') input.shift(); // pnpm run's separator
  let binary: string | undefined;
  let noOpen = false, explicitWebExecution = false;
  const forwarded: string[] = [], workspaces: string[] = [];
  const ports: Record<Service, number> = { web: services.web.default, 'app-server': services['app-server'].default };
  const selected = new Set<Service>();
  for (let i = 0; i < input.length; i++) {
    const flag = input[i];
    const separator = flag.indexOf('=');
    const name = separator === -1 ? flag : flag.slice(0, separator);
    const service = mode === 'web' ? serviceByFlag.get(name) : undefined;
    if (service) {
      if (selected.has(service)) throw new Error(`Duplicate ${name}`);
      selected.add(service);
      let value = separator === -1 ? undefined : flag.slice(separator + 1);
      if (value === undefined) {
        value = input[++i];
        if (!value || value.startsWith('--')) throw new Error(`${name} requires a value`);
      }
      ports[service] = parsePort(name, value);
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
        if (['--local-session-root', '--local-execution-workspace', '--execution-workspace', '--execution-session'].includes(name)) explicitWebExecution = true;
      }
      forwarded.push(flag);
      // Native App Server options are pairs. Preserve opaque values even when
      // they happen to spell a launcher flag; do not reinterpret native syntax.
      if (mode !== 'tui' && !(mode === 'web' && flag.includes('=')) && i + 1 < input.length) forwarded.push(input[++i]);
    }
  }
  if (mode === 'web' && workspaces.length === 0) throw new Error('web requires at least one explicit --workspace');
  return { mode, binary: binary ?? resolve(root, 'target/debug/rustx'), forwarded, workspaces, noOpen, explicitWebExecution, ports };
}
