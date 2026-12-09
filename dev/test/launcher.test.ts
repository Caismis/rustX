import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, readdirSync, statSync, existsSync, realpathSync, rmSync, symlinkSync } from 'node:fs';
import { networkInterfaces, tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArguments } from '../src/arguments.ts';
import { appServerAddressInUse, appServerEndpoint, carrierReadyUrl } from '../src/app-server-readiness.ts';
import { Launcher } from '../src/launcher.ts';
import { AddressInUse, type Spawn, type ChildSpec } from '../src/process.ts';
import { FixtureWorkspaceHost } from '../../web-console/test/fixture-workspace-host.ts';
import { configurationCommand } from '../../tui/src/configuration-command.ts';
import { parseArguments as parseTui } from '../../tui/src/cli.ts';
import { handoff } from '../src/browser.ts';
import { workspacePreferencesFile } from '../src/workspace-registry.ts';

const root = fileURLToPath(new URL('../../', import.meta.url));
const nativeDirectory = mkdtempSync(join(tmpdir(), 'rustx-native-test-'));
const nativeBinary = join(nativeDirectory, 'rustx');
for (const name of ['rustx', 'rustx-execution-client', 'bash-supervisor', 'interactive-supervisor', 'workflow-renderer']) {
  writeFileSync(join(nativeDirectory, name), '#!/bin/sh\nexit 0\n', { mode: 0o755 });
}
after(() => rmSync(nativeDirectory, { recursive: true, force: true }));

function deferred<T>() { let resolve!: (value: T) => void, reject!: (error: Error) => void; const promise = new Promise<T>((a, b) => { resolve = a; reject = b; }); return { promise, resolve, reject }; }
function harness() {
  const calls: { spec: ChildSpec; ready: ReturnType<typeof deferred<string>>; reap: ReturnType<typeof deferred<void>>; exit: (code: number) => void; ownerShutdown: () => void; stops: number }[] = [];
  const changes: (() => void)[] = [];
  const spawn: Spawn = (spec, exit, ownerShutdown) => {
    const call = { spec, ready: deferred<string>(), reap: deferred<void>(), exit, ownerShutdown, stops: 0 };
    calls.push(call); changes.splice(0).forEach(resolve => resolve());
    return { ready: call.ready.promise, stop: () => { call.stops++; return call.reap.promise; } };
  };
  return { calls, spawn, async count(n: number) { while (calls.length < n) await new Promise<void>(resolve => changes.push(resolve)); } };
}
function fixture() {
  const directory = mkdtempSync(join(tmpdir(), 'rustx-dev-test-'));
  const a = join(directory, 'workspace with spaces'), b = join(directory, 'second');
  mkdirSync(a); mkdirSync(b); writeFileSync(join(a, 'user-owned'), 'keep');
  const args = parseArguments(['web', '--binary', nativeBinary, '--config', '/settings with spaces.toml', '--runtime-root', '/runtime with spaces', '--workspace', a, '--workspace', b], root);
  return { directory, a, b, args, remove: () => rmSync(directory, { recursive: true, force: true }) };
}

test('composition grammar consumes only owned options; native values remain opaque', () => {
  const result = parseArguments(['app-server', '--', '--binary', nativeBinary, '--config', '/a b', '--model', '--binary', '--runtime-root', '/r'], root);
  assert.equal(result.binary, nativeBinary);
  assert.equal(parseArguments(['web', '--model', '--execution-session', '--workspace', '/w'], root).explicitWebExecution, false);
  assert.equal(parseArguments(['web', '--execution-session=session', '--workspace', '/w'], root).explicitWebExecution, true);
  assert.deepEqual(result.forwarded, ['--config', '/a b', '--model', '--binary', '--runtime-root', '/r']);
  assert.equal(parseArguments(['app-server'], root).binary, join(root, 'target/debug/rustx'));
  for (const argv of [[], ['invalid'], ['web', '--workspace'], ['web', '--workspace', 'relative'], ['web', '--listen', 'ws://x'], ['web', '--token-file', '/x'], ['app-server', '--binary'], ['app-server', '--binary', '/a', '--binary', '/b']]) {
    assert.throws(() => parseArguments(argv, root));
  }
});

test('service hosts default to loopback and accept only explicit IP literals in Web mode', () => {
  assert.deepEqual(parseArguments(['web', '--workspace', '/w'], root).hosts, { web: '127.0.0.1', 'app-server': '127.0.0.1' });
  assert.deepEqual(parseArguments(['web', '--host', '0.0.0.0', '--app-server-host=::', '--workspace', '/w'], root).hosts, { web: '0.0.0.0', 'app-server': '::' });
  assert.deepEqual(parseArguments(['web', '--host=127.0.0.2', '--app-server-host', '::1', '--workspace', '/w'], root).hosts, { web: '127.0.0.2', 'app-server': '::1' });
  assert.deepEqual(parseArguments(['web', '--host', '0.0.0.0', '--workspace', '/w'], root).forwarded, []);
  for (const argv of [
    ['web', '--workspace', '/w', '--host'], ['web', '--workspace', '/w', '--host='], ['web', '--workspace', '/w', '--host', '--no-open'],
    ['web', '--workspace', '/w', '--host', 'localhost'], ['web', '--workspace', '/w', '--host', '999.1.1.1'], ['web', '--workspace', '/w', '--host', '[::1]'],
    ['web', '--workspace', '/w', '--host', 'fe80::1%eth0'], ['web', '--workspace', '/w', '--host', '::1%lo'],
    ['web', '--workspace', '/w', '--app-server-host', 'app.internal'],
    ['web', '--workspace', '/w', '--host', '0.0.0.0', '--host=::'], ['web', '--workspace', '/w', '--app-server-host', '::', '--app-server-host=::1'],
  ]) assert.throws(() => parseArguments(argv, root), Error, JSON.stringify(argv));
  assert.deepEqual(parseArguments(['web', '--host', '0:0:0:0:0:0:0:0', '--app-server-host', '::ffff:0.0.0.0', '--workspace', '/w'], root).hosts, { web: '::', 'app-server': '0.0.0.0' });
  assert.deepEqual(parseArguments(['web', '--host', '::ffff:127.0.0.1', '--app-server-host', '0:0:0:0:0:0:0:1', '--workspace', '/w'], root).hosts, { web: '127.0.0.1', 'app-server': '::1' });
  const native = parseArguments(['app-server', '--host', '0.0.0.0', '--app-server-host', '::'], root);
  assert.deepEqual(native.forwarded, ['--host', '0.0.0.0', '--app-server-host', '::']);
  assert.deepEqual(native.hosts, { web: '127.0.0.1', 'app-server': '127.0.0.1' });
});

test('service ports default to the deterministic table and accept only explicit overrides', () => {
  assert.deepEqual(parseArguments(['web', '--workspace', '/w'], root).ports, { web: 7217, 'app-server': 7218 });
  assert.deepEqual(parseArguments(['web', '--port', '9000', '--app-server-port=9001', '--workspace', '/w'], root).ports, { web: 9000, 'app-server': 9001 });
  assert.deepEqual(parseArguments(['web', '--port=0', '--app-server-port', '0', '--workspace', '/w'], root).ports, { web: 0, 'app-server': 0 });
  assert.deepEqual(parseArguments(['web', '--port', '9000', '--app-server-port', '9001', '--workspace', '/w'], root).forwarded, []);
  for (const argv of [
    ['web', '--workspace', '/w', '--port', '80'], ['web', '--workspace', '/w', '--port', '65536'],
    ['web', '--workspace', '/w', '--port', 'abc'], ['web', '--workspace', '/w', '--port=1023'],
    ['web', '--workspace', '/w', '--app-server-port', '80'], ['web', '--workspace', '/w', '--app-server-port', '65536'],
    ['web', '--workspace', '/w', '--port', '1024', '--port', '1025'], ['web', '--workspace', '/w', '--app-server-port=1024', '--app-server-port', '1025'],
    ['web', '--workspace', '/w', '--port'], ['web', '--workspace', '/w', '--app-server-port'],
    ['web', '--workspace', '/w', '--port', '--no-open'],
  ]) assert.throws(() => parseArguments(argv, root), Error, JSON.stringify(argv));
});

test('app-server and tui modes leave port flags to their native grammar', () => {
  const native = parseArguments(['app-server', '--port', '80', '--app-server-port', 'abc'], root);
  assert.deepEqual(native.forwarded, ['--port', '80', '--app-server-port', 'abc']);
  assert.deepEqual(native.ports, { web: 7217, 'app-server': 7218 });
  assert.deepEqual(parseArguments(['tui', '--port', '80'], root).forwarded, ['--port', '80']);
});

test('Web binds the default App Server port, hands the Web port to the carrier, and honors both overrides', async t => {
  const f = fixture(); t.after(f.remove);
  for (const [flags, webPort, listen] of [
    [[], '7217', 'ws://127.0.0.1:7218'],
    [['--port', '9000', '--app-server-port', '9001'], '9000', 'ws://127.0.0.1:9001'],
    [['--port', '0', '--app-server-port', '0'], '0', 'ws://127.0.0.1:0'],
  ] as const) {
    const h = harness(), launcher = new Launcher(root, h.spawn, join(f.directory, 'state'));
    const starting = launcher.start(parseArguments(['web', '--binary', nativeBinary, '--workspace', f.a, ...flags], root));
    const app = h.calls[0];
    assert.equal(app.spec.args[app.spec.args.indexOf('--listen') + 1], listen);
    app.ready.resolve('ws://127.0.0.1:4242/');
    await h.count(2);
    assert.equal(h.calls[1].spec.env!.RUSTX_WEB_PORT, webPort);
    h.calls[1].ready.resolve('http://127.0.0.1:4243/');
    await starting;
    const stopping = launcher.settle(0); h.calls.forEach(call => call.reap.resolve()); await stopping;
  }
});

test('Web binds configured hosts, brackets IPv6, and dials wildcard listeners through loopback', async t => {
  const f = fixture(); t.after(f.remove);
  const messages: string[] = [], printed: string[] = [];
  t.mock.method(process.stderr, 'write', (message: string) => { messages.push(message); return true; });
  t.mock.method(console, 'log', (...args: unknown[]) => { printed.push(args.join(' ')); });
  const h = harness(), launcher = new Launcher(root, h.spawn, join(f.directory, 'state'));
  const args = parseArguments(['web', '--binary', nativeBinary, '--workspace', f.a, '--host', '0.0.0.0', '--app-server-host', '0.0.0.0', '--port', '9000', '--app-server-port', '9001'], root);
  const starting = launcher.start(args);
  const app = h.calls[0];
  assert.equal(app.spec.args[app.spec.args.indexOf('--listen') + 1], 'ws://0.0.0.0:9001');
  app.ready.resolve('ws://0.0.0.0:4100/');
  await h.count(2);
  assert.equal(h.calls[1].spec.env!.RUSTX_WEB_HOST, '0.0.0.0');
  assert.equal(h.calls[1].spec.env!.RUSTX_WEB_PORT, '9000');
  h.calls[1].ready.resolve('http://127.0.0.1:4101/');
  const ready = await starting;
  assert.equal(ready!.endpoint, 'ws://127.0.0.1:4100/');
  assert.equal(JSON.parse(readFileSync(ready!.hostConfigFile, 'utf8')).endpoint, 'ws://127.0.0.1:4100/');
  assert.equal(JSON.parse(readFileSync(h.calls[1].spec.env!.RUSTX_WEB_BOOTSTRAP_CONFIG!, 'utf8')).appServerEndpoint, 'ws://127.0.0.1:4100/');
  assert.match(ready!.url, /^http:\/\/127\.0\.0\.1:4101\/\?token=/);
  assert.ok(messages.join('').includes('[dev] WARNING: App Server listens on 0.0.0.0:4100 over plaintext WebSocket. Anyone on that network who obtains the startup URL or token controls these Workspaces.'));
  assert.ok(messages.join('').includes('[dev] WARNING: WebUI listens on 0.0.0.0:4101 over plaintext HTTP. Anyone on that network who obtains the startup URL or token controls these Workspaces.'));
  const lan = Object.values(networkInterfaces()).flatMap(entries => entries ?? []).filter(entry => entry.family === 'IPv4' && !entry.internal && !entry.address.startsWith('169.254.'));
  assert.deepEqual(printed, lan.map(entry => `[dev] rustX Web: http://${entry.address}:4101/?token=${new URL(ready!.url).searchParams.get('token')}`));
  const stopping = launcher.settle(0); h.calls.forEach(call => call.reap.resolve()); await stopping;
});

test('IPv6 wildcard binds bracket their listen address, dial through [::1], and skip undialable addresses', async t => {
  const f = fixture(); t.after(f.remove);
  const messages: string[] = [], printed: string[] = [];
  t.mock.method(process.stderr, 'write', (message: string) => { messages.push(message); return true; });
  t.mock.method(console, 'log', (...args: unknown[]) => { printed.push(args.join(' ')); });
  const h = harness(), launcher = new Launcher(root, h.spawn, join(f.directory, 'state'));
  const starting = launcher.start(parseArguments(['web', '--binary', nativeBinary, '--workspace', f.a, '--host', '0:0:0:0:0:0:0:0', '--app-server-host', '0:0:0:0:0:0:0:0'], root));
  assert.equal(h.calls[0].spec.args[h.calls[0].spec.args.indexOf('--listen') + 1], 'ws://[::]:7218');
  h.calls[0].ready.resolve('ws://[::]:4200/');
  await h.count(2);
  assert.equal(h.calls[1].spec.env!.RUSTX_WEB_HOST, '::');
  h.calls[1].ready.resolve('http://[::1]:4201/');
  const ready = await starting;
  assert.equal(ready!.endpoint, 'ws://[::1]:4200/');
  assert.match(ready!.url, /^http:\/\/\[::1\]:4201\/\?token=/);
  assert.ok(messages.join('').includes('[dev] WARNING: App Server listens on [::]:4200 over plaintext WebSocket.'));
  assert.ok(messages.join('').includes('[dev] WARNING: WebUI listens on [::]:4201 over plaintext HTTP.'));
  const lan = Object.values(networkInterfaces()).flatMap(entries => entries ?? []).filter(entry => entry.family === 'IPv6' && !entry.internal && !entry.scopeid && !/^(fe8|fe9|fea|feb)/i.test(entry.address));
  assert.deepEqual(printed, lan.map(entry => `[dev] rustX Web: http://[${entry.address}]:4201/?token=${new URL(ready!.url).searchParams.get('token')}`));
  assert.ok(!printed.some(line => /fe80:|169\.254\.|%/.test(line)), printed.join('\n'));
  const stopping = launcher.settle(0); h.calls.forEach(call => call.reap.resolve()); await stopping;
});

test('a mapped loopback App Server host is not warned as non-loopback', async t => {
  const f = fixture(); t.after(f.remove);
  const messages: string[] = [];
  t.mock.method(process.stderr, 'write', (message: string) => { messages.push(message); return true; });
  t.mock.method(console, 'log', () => {});
  const h = harness(), launcher = new Launcher(root, h.spawn, join(f.directory, 'state'));
  const starting = launcher.start(parseArguments(['web', '--binary', nativeBinary, '--workspace', f.a, '--app-server-host', '::ffff:127.0.0.1'], root));
  assert.equal(h.calls[0].spec.args[h.calls[0].spec.args.indexOf('--listen') + 1], 'ws://127.0.0.1:7218');
  h.calls[0].ready.resolve('ws://127.0.0.1:4200/');
  await h.count(2);
  h.calls[1].ready.resolve('http://127.0.0.1:4201/');
  const ready = await starting;
  assert.ok(ready);
  assert.ok(!messages.join('').includes('WARNING'), messages.join(''));
  const stopping = launcher.settle(0); h.calls.forEach(call => call.reap.resolve()); await stopping;
});

for (const [component, port, flag, label] of [
  ['app-server', 7218, '--app-server-port', 'App Server'],
  ['web', 7217, '--port', 'WebUI'],
] as const) test(`${component} port conflict fails fast with one actionable line`, async t => {
  const f = fixture(); t.after(f.remove);
  const h = harness(), launcher = new Launcher(root, h.spawn, join(f.directory, 'state'));
  const messages: string[] = [];
  t.mock.method(process.stderr, 'write', (message: string) => { messages.push(message); return true; });
  const starting = launcher.start(f.args);
  const index = component === 'web' ? 1 : 0;
  if (component === 'web') { h.calls[0].ready.resolve('ws://127.0.0.1:4242/'); await h.count(2); }
  const scratch = dirname(h.calls[0].spec.args.at(-1)!);
  h.calls[index].ready.reject(new AddressInUse(component, '127.0.0.1', port));
  h.calls.forEach(call => call.reap.resolve());
  await starting;
  assert.equal(await launcher.done, 1);
  assert.deepEqual(h.calls.map(call => call.stops), component === 'web' ? [1, 1] : [1]);
  assert.equal(existsSync(scratch), false);
  assert.ok(messages.join('').includes(`[dev] ${label} port 127.0.0.1:${port} is already in use. Stop the process that owns it, pass ${flag} <N>, or pass ${flag} 0 for a free port.`));
});

test('an IPv6 port conflict is printed with brackets', async t => {
  const f = fixture(); t.after(f.remove);
  const h = harness(), launcher = new Launcher(root, h.spawn, join(f.directory, 'state'));
  const messages: string[] = [];
  t.mock.method(process.stderr, 'write', (message: string) => { messages.push(message); return true; });
  t.mock.method(console, 'log', () => {});
  const starting = launcher.start(parseArguments(['web', '--binary', nativeBinary, '--workspace', f.a, '--host', '::1'], root));
  h.calls[0].ready.resolve('ws://127.0.0.1:4242/');
  await h.count(2);
  h.calls[1].ready.reject(new AddressInUse('web', '::1', 39091));
  h.calls.forEach(call => call.reap.resolve());
  await starting;
  assert.equal(await launcher.done, 1);
  assert.ok(messages.join('').includes('[dev] WebUI port [::1]:39091 is already in use. Stop the process that owns it, pass --port <N>, or pass --port 0 for a free port.'), messages.join(''));
});

test('App Server invokes the selected native executable with exact configuration arguments and propagates failure', async () => {
  const h = harness(), launcher = new Launcher(root, h.spawn);
  const forwarded = ['--config', '/path with spaces', '--model', 'default', '--runtime-root', '/runtime', '--listen', 'stdio'];
  await launcher.start(parseArguments(['app-server', '--binary', nativeBinary, ...forwarded], root));
  const child = h.calls[0];
  assert.equal(child.spec.command, nativeBinary);
  assert.deepEqual(child.spec.args, ['app-server', ...forwarded]);
  child.exit(27);
  child.reap.resolve();
  assert.equal(await launcher.done, 27);
  assert.equal(child.stops, 1);
});

test('TUI delegates unchanged arguments to the existing composition root and native host contract', async () => {
  const h = harness(), launcher = new Launcher(root, h.spawn);
  const forwarded = ['--config', '/user/rustx.toml', '--model', 'default', '--runtime-root', '/runtime', '--workspace', '/workspace with spaces', '--resume'];
  await launcher.start(parseArguments(['tui', '--binary', nativeBinary, ...forwarded], root));
  const child = h.calls[0];
  assert.equal(child.spec.command, process.execPath);
  assert.deepEqual(child.spec.args, [join(root, 'tui/src/main.ts'), '--binary', nativeBinary, ...forwarded]);
  const parsed = parseTui(child.spec.args.slice(1));
  assert.deepEqual(parsed.mode, { kind: 'local', binary: nativeBinary, launch: { config: '/user/rustx.toml', runtimeRoot: '/runtime' } });
  assert.equal(parsed.sessionSettings.cwd, '/workspace with spaces');
  assert.deepEqual(parsed.sessionSettings.model, { model: 'default' });
  assert.throws(() => parseTui(['--binary', nativeBinary, '--unknown']), /unknown/);
  assert.throws(() => parseTui(['--binary', nativeBinary, '--cwd', '/obsolete']), /unknown/);
  const stopping = launcher.settle(0); child.reap.resolve(); await stopping;
});

test('installed TUI forwards native configuration commands and their exit codes', async () => {
  for (const forwarded of [['config', 'show', '--sources'], ['init', '--help'], ['doctor', '--help'], ['workflow', '--help']]) {
    const h = harness(), launcher = new Launcher(root, h.spawn, undefined, true);
    await launcher.start(parseArguments(['tui', '--binary', nativeBinary, ...forwarded], root));
    const child = h.calls[0];
    assert.deepEqual(configurationCommand(child.spec.args.slice(1)), { binary: nativeBinary, arguments: forwarded });
    child.exit(27);
    child.reap.resolve();
    assert.equal(await launcher.done, 27);
  }
});

test('installed interactive TUI starts the local Session composition', async t => {
  const f = fixture(); t.after(f.remove);
  const h = harness(), launcher = new Launcher(root, h.spawn, undefined, true);
  await launcher.start(parseArguments(['tui', '--binary', nativeBinary, '--workspace', f.a], root));
  const child = h.calls[0];
  assert.ok(child.spec.args.includes('--local-session-execution'));
  const parsed = parseTui(child.spec.args.slice(1));
  assert.equal(parsed.mode.kind === 'local' && parsed.mode.launch.localSessionRoot, realpathSync(f.a));
  child.exit(0);
  child.reap.resolve();
  assert.equal(await launcher.done, 0);
});

test('Web creates one token/config, passes the bound endpoint, and cleanup waits for BOTH owned children', async t => {
  const f = fixture(); t.after(f.remove);
  const h = harness(), launcher = new Launcher(root, h.spawn, join(f.directory, 'state'));
  const starting = launcher.start(f.args);
  await h.count(1);
  const app = h.calls[0], tokenFile = app.spec.args[app.spec.args.indexOf('--token-file') + 1], productHostTokenFile = app.spec.args[app.spec.args.indexOf('--product-host-token-file') + 1];
  const scratch = dirname(tokenFile);
  t.after(() => rmSync(scratch, { recursive: true, force: true }));
  assert.equal(app.spec.component, 'app-server');
  assert.deepEqual(app.spec.args, ['app-server', ...f.args.forwarded, '--local-session-root', f.a, '--local-session-root', f.b, '--listen', 'ws://127.0.0.1:7218', '--token-file', tokenFile, '--local-workspace-picker', '--product-host-token-file', productHostTokenFile]);
  assert.match(readFileSync(tokenFile, 'utf8'), /^[A-Za-z0-9_-]{43}$/);
  assert.equal(statSync(tokenFile).mode & 0o777, 0o600);
  assert.equal(statSync(productHostTokenFile).mode & 0o777, 0o600);
  assert.match(readFileSync(productHostTokenFile, 'utf8'), /^[A-Za-z0-9_-]{43}$/);
  assert.notEqual(readFileSync(productHostTokenFile, 'utf8'), readFileSync(tokenFile, 'utf8'));
  assert.equal(statSync(scratch).mode & 0o777, 0o700);
  assert.deepEqual(readdirSync(scratch), ['product-host-token', 'transport-token']);
  app.ready.resolve('ws://127.0.0.1:4242/');
  await h.count(2);
  const web = h.calls[1], configFile = web.spec.env!.RUSTX_WORKSPACE_HOST_CONFIG!;
  const config = JSON.parse(readFileSync(configFile, 'utf8'));
  assert.deepEqual(config, { nativeFilesystem: 'shared' as const, terminalSupervisor: join(nativeDirectory, 'interactive-supervisor'), endpoint: 'ws://127.0.0.1:4242/', transportToken: readFileSync(tokenFile, 'utf8'), productHostToken: readFileSync(productHostTokenFile, 'utf8'), picker: true, metadataFile: workspacePreferencesFile(f.args.workspaces, f.args.forwarded, join(f.directory, 'state')) });
  assert.deepEqual(readdirSync(scratch).sort(), ['host-config.json', 'product-host-token', 'transport-token', 'web-bootstrap.json']);
  const bootstrapFile = web.spec.env!.RUSTX_WEB_BOOTSTRAP_CONFIG!;
  const bootstrap = JSON.parse(readFileSync(bootstrapFile, 'utf8'));
  assert.equal(statSync(bootstrapFile).mode & 0o777, 0o600);
  assert.equal(bootstrap.transportTokenFile, tokenFile);
  assert.equal(JSON.stringify(bootstrap).includes(config.productHostToken), false);
  assert.equal(JSON.stringify(bootstrap).includes(productHostTokenFile), false);
  assert.equal(bootstrap.appServerEndpoint, config.endpoint);
  assert.match(bootstrap.browserLaunchToken, /^[A-Za-z0-9_-]{43}$/);
  assert.notEqual(bootstrap.browserLaunchToken, readFileSync(tokenFile, 'utf8'));
  assert.equal(statSync(configFile).mode & 0o777, 0o600);
  assert.equal(web.spec.component, 'web');
  assert.deepEqual(web.spec.args, [join(root, 'web-console/scripts/dev-carrier.ts')]);
  web.ready.resolve('http://127.0.0.1:4243/');
  assert.deepEqual(await starting, { url: `http://127.0.0.1:4243/?token=${bootstrap.browserLaunchToken}`, endpoint: config.endpoint, tokenFile, hostConfigFile: configFile, workspaces: [f.a, f.b] });
  assert.equal(h.calls.length, 2); // no provider, fixture, or extra Host writer
  const terminal = launcher.settle(130);
  assert.equal(launcher.settle(143), terminal);
  app.exit(9); web.exit(0); // competing terminal causes preserve the winner
  app.reap.resolve(); await Promise.resolve();
  assert.ok(existsSync(scratch));
  web.reap.resolve();
  assert.equal(await terminal, 130);
  assert.equal(await launcher.done, 130);
  assert.deepEqual(h.calls.map(c => c.stops), [1, 1]);
  assert.equal(existsSync(scratch), false);
  assert.equal(readFileSync(join(f.a, 'user-owned'), 'utf8'), 'keep');
  assert.equal(await launcher.settle(1), 130);
});

test('an explicit Web execution binding controls its own Workspace scope', async t => {
  const f = fixture(); t.after(f.remove);
  const h = harness(), launcher = new Launcher(root, h.spawn, join(f.directory, 'state'));
  const forwarded = [...f.args.forwarded, '--local-execution-workspace', f.a];
  const starting = launcher.start(parseArguments(['web', '--binary', nativeBinary, '--workspace', f.a, ...forwarded], root));
  const app = h.calls[0];
  assert.ok(app.spec.args.includes('--local-execution-workspace'));
  assert.ok(!app.spec.args.includes('--local-session-root'));
  const stopping = launcher.settle(0); app.reap.resolve(); await starting; await stopping;
});

test('installed Web starts with an empty Client registry and enables the private picker', async t => {
  const f = fixture(); t.after(f.remove);
  const h = harness(), launcher = new Launcher(root, h.spawn, join(f.directory, 'state'), true);
  const starting = launcher.start(parseArguments(['web', '--binary', nativeBinary], root));
  h.calls[0].ready.resolve('ws://127.0.0.1:4242/');
  await h.count(2);
  const web = h.calls[1];
  const config = JSON.parse(readFileSync(web.spec.env!.RUSTX_WORKSPACE_HOST_CONFIG!, 'utf8'));
  assert.deepEqual(web.spec.args, [join(root, 'web-console/scripts/installed-carrier.ts')]);
  assert.ok(h.calls[0].spec.args.includes('--local-workspace-picker'));
  assert.ok(!h.calls[0].spec.args.includes('--local-session-root'));
  assert.equal(config.picker, true);
  assert.equal(config.roots, undefined);
  web.ready.resolve('http://127.0.0.1:4243/'); await starting;
  const stopping = launcher.settle(0);
  h.calls.forEach(call => call.reap.resolve()); await stopping;
});

test('Web connects to a remote machine without declaring a shared Host filesystem', async t => {
  const f = fixture(); t.after(f.remove);
  const h = harness(), launcher = new Launcher(root, h.spawn, join(f.directory, 'state'));
  const starting = launcher.start(parseArguments(['web', '--binary', nativeBinary,
    '--execution-ws-listen', '127.0.0.1:0', '--execution-bootstrap-out', join(f.directory, 'client.binding')], root));
  h.calls[0].ready.resolve('ws://127.0.0.1:4242/');
  await h.count(2);
  const web = h.calls[1];
  const config = JSON.parse(readFileSync(web.spec.env!.RUSTX_WORKSPACE_HOST_CONFIG!, 'utf8'));
  assert.ok(h.calls[0].spec.args.includes('--execution-ws-listen'));
  assert.ok(!h.calls[0].spec.args.includes('--local-session-root'));
  assert.equal(config.nativeFilesystem, undefined);
  web.ready.resolve('http://127.0.0.1:4243/'); await starting;
  const stopping = launcher.settle(0);
  h.calls.forEach(call => call.reap.resolve()); await stopping;
});

test('partial startup failure: A ready, B starts/fails, A reaped before scratch disappears', async t => {
  const f = fixture(); t.after(f.remove);
  const h = harness(), launcher = new Launcher(root, h.spawn, join(f.directory, 'state'));
  const starting = launcher.start(f.args);
  const app = h.calls[0], scratch = dirname(app.spec.args.at(-1)!);
  app.ready.resolve('ws://127.0.0.1:4444/');
  await h.count(2);
  const web = h.calls[1];
  web.exit(42); const terminal = launcher.settle(129); web.ready.reject(new Error('Vite startup failed')); web.reap.resolve();
  await Promise.resolve();
  assert.ok(existsSync(scratch));
  assert.equal(app.stops, 1);
  app.reap.resolve();
  await starting;
  assert.equal(await launcher.done, 42);
  assert.equal(await terminal, 42);
  assert.equal(existsSync(scratch), false);
  assert.equal(readFileSync(join(f.a, 'user-owned'), 'utf8'), 'keep');
});

test('Web restart keeps presentation preferences for the same Server registrations', async t => {
  const f = fixture(); t.after(f.remove);
  const state = join(f.directory, 'state');
  const launch = async (endpoint: string, workspaces: string[]) => {
    const h = harness(), launcher = new Launcher(root, h.spawn, state);
    const starting = launcher.start({ ...f.args, workspaces });
    h.calls[0].ready.resolve(endpoint); await h.count(2);
    const config = JSON.parse(readFileSync(h.calls[1].spec.env!.RUSTX_WORKSPACE_HOST_CONFIG!, 'utf8'));
    const host = new FixtureWorkspaceHost({ ...config, registrations: [
      { id: 'workspace-a', cwd: f.a, displayName: 'Workspace A' }, { id: 'workspace-b', cwd: f.b, displayName: 'Workspace B' },
    ] });
    h.calls[1].ready.resolve('http://127.0.0.1:4243/'); await starting;
    const stop = async () => {
      await host.close(); const stopping = launcher.settle(0);
      h.calls.forEach(call => call.reap.resolve()); await stopping;
    };
    t.after(stop);
    return { config, host, stop, scratch: dirname(h.calls[0].spec.args.at(-1)!) };
  };
  const first = await launch('ws://127.0.0.1:4242/', f.args.workspaces);
  const catalog = await first.host.listWorkspaces(), [a, b] = catalog.workspaces;
  await first.host.renameWorkspace(catalog, b.id, 'Chosen before Send');
  await first.host.reorderWorkspace(catalog, b.id, a.id);
  await first.host.selectWorkspace(catalog, b.id, { client: '11111111-1111-4111-8111-111111111111', sequence: 1 });
  await first.stop();
  assert.equal(existsSync(first.scratch), false);
  assert.equal(existsSync(first.config.metadataFile), true);
  const second = await launch('ws://127.0.0.1:5252/', [...f.args.workspaces].reverse());
  const restored = await second.host.listWorkspaces();
  assert.equal(second.config.metadataFile, first.config.metadataFile);
  assert.notEqual(restored.authorityId, catalog.authorityId);
  assert.equal(restored.preferredWorkspace, b.id);
  assert.deepEqual(restored.workspaces.map(row => [row.id, row.displayName, row.displayPath]), [[b.id, 'Chosen before Send', f.b], [a.id, a.displayName, f.a]]);
  await assert.rejects(second.host.selectWorkspace(catalog, a.id, { client: '11111111-1111-4111-8111-111111111111', sequence: 2 }), /authority replaced/);
  assert.notEqual(workspacePreferencesFile(f.args.workspaces, [...f.args.forwarded, '--model', 'other'], state), first.config.metadataFile);
  await second.stop();
});

test('signal fence wins over late readiness: no Host config or second child after settlement', async t => {
  const f = fixture(); t.after(f.remove);
  const h = harness(), launcher = new Launcher(root, h.spawn, join(f.directory, 'state'));
  const starting = launcher.start(f.args), app = h.calls[0];
  const scratch = dirname(app.spec.args.at(-1)!);
  const terminal = launcher.settle(129);
  app.ready.resolve('ws://127.0.0.1:4444/');
  await Promise.resolve();
  assert.equal(h.calls.length, 1);
  assert.deepEqual(readdirSync(scratch), ['product-host-token', 'transport-token']);
  app.exit(0); app.reap.resolve();
  await starting;
  assert.equal(await terminal, 129);
  assert.equal(existsSync(scratch), false);
  assert.equal(h.calls.length, 1);
});

test('terminal fence before start creates nothing, and missing binary is actionable', async () => {
  const h = harness(), launcher = new Launcher(root, h.spawn);
  await launcher.settle(130);
  await launcher.start(parseArguments(['app-server', '--binary', nativeBinary], root));
  assert.equal(h.calls.length, 0);
  const missing = new Launcher(root, h.spawn);
  await missing.start(parseArguments(['app-server', '--binary', '/missing/rustx'], root));
  assert.equal(await missing.done, 1);
  assert.equal(h.calls.length, 0);
});

test('unexpected successful child exit while running still stops its sibling and fails composition', async t => {
  const f = fixture(); t.after(f.remove);
  const h = harness(), launcher = new Launcher(root, h.spawn, join(f.directory, 'state'));
  const starting = launcher.start(f.args), app = h.calls[0];
  app.ready.resolve('ws://127.0.0.1:4444/'); await h.count(2);
  const web = h.calls[1]; web.ready.resolve('http://127.0.0.1:4445/');
  const ready = await starting;
  web.exit(0); web.reap.resolve();
  await Promise.resolve();
  assert.equal(app.stops, 1);
  assert.ok(existsSync(ready!.tokenFile));
  app.reap.resolve();
  assert.equal(await launcher.done, 1);
  assert.equal(existsSync(ready!.tokenFile), false);
});

test('spawn exception after scratch allocation converges on cleanup without starting another child', async t => {
  const f = fixture(); t.after(f.remove);
  let scratch = '';
  const launcher = new Launcher(root, spec => {
    scratch = dirname(spec.args.at(-1)!);
    throw new Error('process boundary failed');
  });
  await launcher.start(f.args);
  assert.equal(await launcher.done, 1);
  assert.equal(existsSync(scratch), false);
});


test('carrier ready URLs accept any IPv4 or IPv6 literal and reject DNS names', () => {
  for (const value of ['http://127.0.0.1:7217/', 'http://0.0.0.0:7217/', 'http://[::]:7217/', 'http://[::1]:7217/']) assert.equal(carrierReadyUrl(value), true);
  for (const value of ['http://localhost:7217/', 'http://127.0.0.1/', 'http://127.0.0.1:0/', 'http://127.0.0.1:65536/', 'https://127.0.0.1:7217/', 'http://[::]:7217/x']) assert.equal(carrierReadyUrl(value), false);
});

test('native readiness parser accepts bounded IPv4, IPv6 and wildcard announcements', () => {
  assert.equal(appServerEndpoint('rustx app-server listening ws://127.0.0.1:1234'), 'ws://127.0.0.1:1234');
  assert.equal(appServerEndpoint('rustx app-server listening ws://0.0.0.0:1234'), 'ws://0.0.0.0:1234');
  assert.equal(appServerEndpoint('rustx app-server listening ws://[::]:1234'), 'ws://[::]:1234');
  assert.equal(appServerEndpoint('rustx app-server listening ws://[::1]:1234\r'), 'ws://[::1]:1234');
  for (const line of ['listening ws://127.0.0.1:1234', 'rustx app-server listening ws://localhost:1234', 'rustx app-server listening ws://::1:1234', 'rustx app-server listening ws://999.1.1.1:1234', 'rustx app-server listening ws://127.0.0.1:12 unexpected', 'rustx app-server listening ws://127.0.0.1:0', 'rustx app-server listening ws://127.0.0.1:65536', 'x'.repeat(513)]) assert.equal(appServerEndpoint(line), undefined);
});

test('native readiness parser accepts bounded IPv4, IPv6 and wildcard in-use diagnostics with their host', () => {
  assert.deepEqual(appServerAddressInUse('rustx app-server address in use ws://127.0.0.1:7218'), { host: '127.0.0.1', port: 7218 });
  assert.deepEqual(appServerAddressInUse('rustx app-server address in use ws://0.0.0.0:7218'), { host: '0.0.0.0', port: 7218 });
  assert.deepEqual(appServerAddressInUse('rustx app-server address in use ws://[::]:7218'), { host: '::', port: 7218 });
  assert.deepEqual(appServerAddressInUse('rustx app-server address in use ws://[0:0:0:0:0:0:0:1]:7218'), { host: '::1', port: 7218 });
  for (const line of ['address in use ws://127.0.0.1:7218', 'rustx app-server address in use ws://localhost:7218', 'rustx app-server address in use ws://::1:7218', 'rustx app-server address in use ws://127.0.0.1:7218 unexpected', 'rustx app-server address in use ws://127.0.0.1:0', 'rustx app-server address in use ws://127.0.0.1:65536', 'x'.repeat(513)]) assert.equal(appServerAddressInUse(line), undefined);
});

test('each composition mints distinct credentials; browser handoff waits for carrier readiness', async t => {
  const f = fixture(); t.after(f.remove);
  const seen = new Set<string>();
  for (const noOpen of [false, true]) {
    const h = harness(), launcher = new Launcher(root, h.spawn, join(f.directory, 'state')), opened: string[] = [], printed: string[] = [];
    const started = launcher.start({ ...f.args, noOpen }).then(async ready => {
      assert.ok(ready); await handoff(ready.url, noOpen, async url => { opened.push(url); }, line => printed.push(line)); return ready;
    });
    const native = h.calls[0].spec.args;
    const token = readFileSync(native[native.indexOf('--token-file') + 1], 'utf8');
    const privateToken = readFileSync(native[native.indexOf('--product-host-token-file') + 1], 'utf8');
    assert.ok(!seen.has(privateToken)); seen.add(privateToken);
    assert.notEqual(privateToken, token);
    assert.ok(!seen.has(token)); seen.add(token);
    h.calls[0].ready.resolve('ws://127.0.0.1:1234/'); await h.count(2);
    const config = JSON.parse(readFileSync(h.calls[1].spec.env!.RUSTX_WEB_BOOTSTRAP_CONFIG!, 'utf8'));
    assert.ok(!seen.has(config.browserLaunchToken)); seen.add(config.browserLaunchToken);
    assert.deepEqual(opened, []); assert.deepEqual(printed, []);
    h.calls[1].ready.resolve('http://127.0.0.1:1235/'); const ready = await started;
    assert.deepEqual(opened, noOpen ? [] : [ready.url]); assert.equal(printed.length, 1);
    assert.ok(!printed.join('').includes(token));
    assert.ok(!printed.join('').includes(privateToken));
    assert.ok(!JSON.stringify(config).includes(privateToken));
    const settled = launcher.settle(0); h.calls.forEach(call => call.reap.resolve()); await settled;
    assert.equal(existsSync(config.transportTokenFile), false);
  }
});

for (const [forwarded, expected] of [
  [[], 'shutdown-on-eof'],
  [['--listen', 'stdio'], 'shutdown-on-eof'],
  [['--listen', 'ws://127.0.0.1:8080'], undefined],
  [['--help'], undefined],
  [['--model', '--listen'], 'shutdown-on-eof'],
] as const) test(`standalone transport ownership is explicit for ${JSON.stringify(forwarded)}`, async () => {
  const h = harness(), launcher = new Launcher(root, h.spawn);
  await launcher.start(parseArguments(['app-server', '--binary', nativeBinary, ...forwarded], root));
  assert.equal(h.calls[0].spec.ownerStdin, expected);
  assert.equal(h.calls[0].spec.protocolStdio, true);
  if (forwarded.length === 0) assert.deepEqual(h.calls[0].spec.args, ['app-server', '--listen', 'stdio']);
  const terminal = launcher.settle(0); h.calls[0].reap.resolve(); await terminal;
});

for (const first of ['eof', 'child', 'SIGINT', 'SIGHUP', 'SIGTERM'] as const) test(`standalone terminal race preserves ${first} and reaps once`, async () => {
  const h = harness(), launcher = new Launcher(root, h.spawn);
  await launcher.start(parseArguments(['app-server', '--binary', nativeBinary], root));
  const child = h.calls[0];
  const codes = { eof: 0, child: 27, SIGINT: 130, SIGHUP: 129, SIGTERM: 143 };
  if (first === 'eof') child.ownerShutdown();
  else if (first === 'child') child.exit(27);
  else void launcher.settle(codes[first]);
  child.ownerShutdown(); child.exit(27);
  const terminal = launcher.settle(129);
  assert.equal(launcher.settle(130), terminal);
  assert.equal(launcher.settle(143), terminal);
  child.reap.resolve();
  assert.equal(await terminal, codes[first]);
  assert.equal(await launcher.done, codes[first]);
  assert.equal(child.stops, 1);
});

for (const missing of ['bash-supervisor', 'interactive-supervisor', 'workflow-renderer', 'rustx-execution-client']) {
  test(`missing ${missing} prevents launch before any child starts`, async t => {
    const directory = mkdtempSync(join(tmpdir(), 'rustx-incomplete-'));
    t.after(() => rmSync(directory, { recursive: true, force: true }));
    for (const name of ['rustx', 'bash-supervisor', 'interactive-supervisor', 'workflow-renderer', 'rustx-execution-client']) {
      if (name !== missing) writeFileSync(join(directory, name), '#!/bin/sh\nexit 0\n', { mode: 0o755 });
    }
    const h = harness(), launcher = new Launcher(root, h.spawn);
    const messages: string[] = [];
    t.mock.method(process.stderr, 'write', (message: string) => { messages.push(message); return true; });
    const mode = missing === 'rustx-execution-client' ? ['web', '--workspace', directory] : ['tui'];
    await launcher.start(parseArguments([...mode, '--binary', join(directory, 'rustx')], root));
    assert.equal(await launcher.done, 1);
    assert.equal(h.calls.length, 0);
    assert.ok(messages.join('').includes(join(directory, missing)));
    assert.ok(messages.join('').includes('cargo build --bins'));
  });
}

test('symlinked native binary resolves helpers beside its real executable', async t => {
  const directory = mkdtempSync(join(tmpdir(), 'rustx-link-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const binary = join(directory, 'rustx');
  symlinkSync(nativeBinary, binary);
  const h = harness(), launcher = new Launcher(root, h.spawn);
  await launcher.start(parseArguments(['tui', '--binary', binary], root));
  assert.equal(h.calls.length, 1);
  const stopping = launcher.settle(0); h.calls[0].reap.resolve(); await stopping;
});

test('app-server launches the bare native executable without helper siblings', async t => {
  const directory = mkdtempSync(join(tmpdir(), 'rustx-standalone-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const binary = join(directory, 'rustx');
  writeFileSync(binary, '#!/bin/sh\nexit 0\n', { mode: 0o755 });
  const h = harness(), launcher = new Launcher(root, h.spawn);
  await launcher.start(parseArguments(['app-server', '--binary', binary], root));
  assert.equal(h.calls.length, 1);
  assert.equal(h.calls[0].spec.command, binary);
  assert.deepEqual(h.calls[0].spec.args, ['app-server', '--listen', 'stdio']);
  assert.equal(h.calls[0].spec.component, 'app-server');
  // Nothing was needed or created beside the executable: no Client,
  // Python, or native helper.
  assert.deepEqual(readdirSync(directory), ['rustx']);
  const terminal = launcher.settle(0); h.calls[0].reap.resolve(); await terminal;
});
