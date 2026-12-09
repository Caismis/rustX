import { accessSync, constants, mkdtempSync, writeFileSync, rmSync, statSync, realpathSync } from 'node:fs';
import { randomBytes } from 'node:crypto';
import { networkInterfaces, tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import type { LocalHostConfig } from '../../web-console/host/workspaces.ts';
import { formatHost, isLoopbackHost, isWildcardHost, parseIp, services, type Arguments } from './arguments.ts';
import { AddressInUse, spawnOwned, type Spawn, type OwnedChild, type ChildSpec } from './process.ts';
import { handoff, openBrowser } from './browser.ts';
import { isNativeConfigurationCommand } from '../../tui/src/configuration-command.ts';
import { workspaceRegistry } from './workspace-registry.ts';

export interface WebReady { url: string; endpoint: string; tokenFile: string; hostConfigFile: string; workspaces: string[] }

/** The announced listener address, dialable from this machine. */
function dialableEndpoint(announced: string): string {
  const url = new URL(announced);
  const host = url.hostname.replace(/^\[|\]$/g, '');
  if (!isWildcardHost(host)) return `${url.protocol}//${url.hostname}:${url.port}/`;
  return `${url.protocol}//${parseIp(host)!.family === 6 ? '[::1]' : '127.0.0.1'}:${url.port}/`;
}

function warning(label: string, host: string, port: string, transport: 'HTTP' | 'WebSocket'): string {
  return `[dev] WARNING: ${label} listens on ${formatHost(host)}:${port} over plaintext ${transport}. Anyone on that network who obtains the startup URL or token controls these Workspaces.\n`;
}

/** Owns the native and UI carrier processes. Native settings stay native. */
export class Launcher {
  readonly done: Promise<number>;
  readonly #root: string;
  readonly #spawn: Spawn;
  readonly #stateDirectory?: string;
  readonly #installed: boolean;
  readonly #children: OwnedChild[] = [];
  readonly #abort = new AbortController();
  #resolveDone!: (code: number) => void;
  #terminal: Promise<number> | undefined;
  #directory: string | undefined;
  #started = false;
  #browserTask?: Promise<void>;

  constructor(root: string, spawn: Spawn = spawnOwned, stateDirectory?: string, installed = false) {
    this.#root = root; this.#spawn = spawn; this.#stateDirectory = stateDirectory; this.#installed = installed;
    this.done = new Promise(resolve => { this.#resolveDone = resolve; });
  }
  #active() { if (this.#abort.signal.aborted) throw new Error('Development composition is settling'); }
  #scratch() {
    this.#active();
    return this.#directory ??= mkdtempSync(join(tmpdir(), 'rustx-dev-'));
  }
  #write(name: string, content: string) {
    this.#active();
    const path = join(this.#scratch(), name);
    writeFileSync(path, content, { mode: 0o600, flag: 'wx' });
    return path;
  }
  #child(spec: ChildSpec, standalone = false) {
    this.#active();
    const child = this.#spawn(spec, code => { void this.settle(standalone ? code : code || 1); }, () => { void this.settle(0); });
    this.#children.push(child);
    return child;
  }
  async #ready(child: OwnedChild) {
    const signal = this.#abort.signal;
    this.#active();
    let abort!: () => void;
    const cancelled = new Promise<never>((_, reject) => {
      abort = () => reject(new Error('Development composition is settling'));
      signal.addEventListener('abort', abort, { once: true });
    });
    try { const result = await Promise.race([child.ready, cancelled]); this.#active(); return result; }
    finally { signal.removeEventListener('abort', abort); }
  }
  async start(args: Arguments): Promise<WebReady | undefined> {
    if (this.#started) throw new Error('Launcher can only start once');
    this.#started = true;
    try {
      this.#active();
      try { accessSync(args.binary, constants.X_OK); }
      catch { throw new Error(`Native binary unavailable: ${args.binary}. Run cargo build --bins, or pass --binary /absolute/path/rustx.`); }
      if (args.mode === 'app-server') {
        const native = [...args.forwarded];
        // Native owns command-only behavior; its only such form is exact --help.
        const commandOnly = native.length === 1 && native[0] === '--help';
        const listen = native.findIndex((argument, index) => index % 2 === 0 && argument === '--listen');
        if (!commandOnly && listen === -1) native.push('--listen', 'stdio');
        const ownerStdin = !commandOnly && (listen === -1 || native[listen + 1] === 'stdio')
          ? 'shutdown-on-eof' : undefined;
        this.#child({ component: 'app-server', command: args.binary, args: ['app-server', ...native], cwd: process.cwd(), protocolStdio: true, ownerStdin }, true);
        return;
      }
      const nativeTui = args.mode === 'tui' && isNativeConfigurationCommand(args.forwarded[0]);
      const externalTui = args.mode === 'tui' && !nativeTui && args.forwarded.includes('--connect');
      const tuiHelp = args.mode === 'tui' && args.forwarded.length === 1 && args.forwarded[0] === '--help';
      // Match Rust's current_exe(): helpers belong beside the resolved
      // executable. Only the combined Web/TUI compositions need them.
      const binaryDirectory = dirname(realpathSync(args.binary));
      const helpers = ['bash-supervisor', 'interactive-supervisor', 'workflow-renderer'];
      if (args.mode === 'web' || this.#installed) helpers.push('rustx-execution-client');
      for (const name of externalTui || nativeTui || tuiHelp ? [] : helpers) {
        const helper = join(binaryDirectory, name);
        try {
          accessSync(helper, constants.X_OK);
          if (!statSync(helper).isFile()) throw new Error('not a file');
        } catch {
          throw new Error(`Native helper unavailable: ${helper}. ${this.#installed ? 'Reinstall the complete rustx bundle.' : 'Run cargo build --bins and keep rustx and its native helper binaries together.'}`);
        }
      }
      if (args.mode === 'tui') {
        const binding = externalTui || tuiHelp ? [] : ['--binary', args.binary];
        if (this.#installed && !externalTui && !nativeTui && !tuiHelp) binding.push('--local-session-execution');
        this.#child({ component: 'tui', command: process.execPath, args: [join(this.#root, 'tui/src/main.ts'), ...binding, ...args.forwarded], cwd: process.cwd(), terminal: true }, true);
        return;
      }
      for (const workspace of args.workspaces) if (!statSync(workspace).isDirectory()) throw new Error(`Workspace is not a directory: ${workspace}`);
      this.#active();
      const transportToken = randomBytes(32).toString('base64url');
      const tokenFile = this.#write('transport-token', transportToken);
      let productHostToken: string;
      do { productHostToken = randomBytes(32).toString('base64url'); } while (productHostToken === transportToken);
      const productHostTokenFile = this.#write('product-host-token', productHostToken);
      const registry = workspaceRegistry(args.workspaces, args.forwarded, this.#stateDirectory);
      // An explicit native execution binding keeps its own Session and Workspace scope.
      const roots = args.explicitWebExecution ? [] : registry.roots.flatMap(({ cwd }) => ['--local-session-root', cwd]);
      const appServerHost = args.hosts['app-server'];
      const announced = await this.#ready(this.#child({ component: 'app-server', command: args.binary,
        args: ['app-server', ...args.forwarded, ...roots, '--listen', `ws://${formatHost(appServerHost)}:${args.ports['app-server']}`, '--token-file', tokenFile, '--local-workspace-picker', '--product-host-token-file', productHostTokenFile], cwd: process.cwd(), readiness: 'app-server' }));
      const endpoint = dialableEndpoint(announced);
      if (!isLoopbackHost(appServerHost)) process.stderr.write(warning(services['app-server'].label, appServerHost, new URL(endpoint).port, 'WebSocket'));
      const config: LocalHostConfig = { nativeFilesystem: 'shared', terminalSupervisor: join(binaryDirectory, 'interactive-supervisor'), endpoint, transportToken, productHostToken, picker: true, browsePicker: true,
        ...registry };
      const hostConfigFile = this.#write('host-config.json', JSON.stringify(config));
      let browserLaunchToken: string;
      do { browserLaunchToken = randomBytes(32).toString('base64url'); } while ([transportToken, productHostToken].includes(browserLaunchToken));
      const bootstrapFile = this.#write('web-bootstrap.json', JSON.stringify({ appServerEndpoint: endpoint, transportTokenFile: tokenFile, browserLaunchToken }));
      const webHost = args.hosts.web;
      const url = await this.#ready(this.#child({ component: 'web', command: process.execPath,
        args: [join(this.#root, 'web-console/scripts', this.#installed ? 'installed-carrier.ts' : 'dev-carrier.ts')], cwd: join(this.#root, 'web-console'),
        env: { ...process.env, RUSTX_WORKSPACE_HOST_CONFIG: hostConfigFile, RUSTX_WEB_BOOTSTRAP_CONFIG: bootstrapFile, RUSTX_WEB_PORT: String(args.ports.web), RUSTX_WEB_HOST: webHost }, readiness: 'web' }));
      if (!isLoopbackHost(webHost)) process.stderr.write(warning(services.web.label, webHost, new URL(url).port, 'HTTP'));
      const startup = new URL(url); startup.searchParams.set('token', browserLaunchToken);
      if (isWildcardHost(webHost)) {
        const family = parseIp(webHost)!.family, printed = new Set<string>([startup.href]);
        for (const entries of Object.values(networkInterfaces())) for (const entry of entries ?? []) {
          const ip = parseIp(entry.address);
          if (!ip || ip.family !== family || entry.internal || entry.scopeid || ip.linkLocal) continue;
          const address = `http://${formatHost(ip.canonical)}:${startup.port}/?token=${browserLaunchToken}`;
          if (printed.has(address)) continue;
          printed.add(address);
          console.log(`[dev] rustX Web: ${address}`);
        }
      }
      return { url: startup.href, endpoint, tokenFile, hostConfigFile, workspaces: args.workspaces };
    } catch (error) {
      if (!this.#abort.signal.aborted) {
        if (error instanceof AddressInUse) {
          const { label, flag } = services[error.component];
          process.stderr.write(`[dev] ${label} port ${formatHost(error.host)}:${error.port} is already in use. Stop the process that owns it, pass ${flag} <N>, or pass ${flag} 0 for a free port.\n`);
        } else process.stderr.write(`[dev] ${String(error)}\n`);
      }
      await this.settle(1);
      return;
    }
  }
  handoff(ready: WebReady, noOpen: boolean) {
    if (this.#abort.signal.aborted || this.#browserTask) return;
    this.#browserTask = handoff(ready.url, noOpen, url => openBrowser(url, this.#abort.signal), console.log,
      message => { if (!this.#abort.signal.aborted) console.error(message); });
  }
  settle(code: number): Promise<number> {
    if (this.#terminal) return this.#terminal;
    // Linearization point: synchronous fence BEFORE any cleanup await. Resource
    // allocation and ownership registration are synchronous, never in flight here.
    this.#abort.abort();
    this.#terminal = Promise.resolve().then(async () => {
      const results = await Promise.allSettled(this.#children.map(child => child.stop()));
      await this.#browserTask;
      for (const result of results) if (result.status === 'rejected') {
        process.stderr.write(`[dev] cleanup: ${String(result.reason)}\n`); code = 1;
      }
      try { if (this.#directory) rmSync(this.#directory, { recursive: true, force: true }); }
      catch (error) { process.stderr.write(`[dev] scratch cleanup: ${String(error)}\n`); code = 1; }
      this.#resolveDone(code);
      return code;
    });
    return this.#terminal;
  }
}
