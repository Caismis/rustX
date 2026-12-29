import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';

const root = process.cwd();
const { Launcher } = await import(`${root}/dev/src/launcher.ts`);
const { parseArguments } = await import(`${root}/dev/src/arguments.ts`);
const { spawnOwned } = await import(`${root}/dev/src/process.ts`);
const history = process.argv[2] === 'history';
const dir = mkdtempSync(join(tmpdir(), 'w-'));
const workspace = join(dir, 'local workspace');
mkdirSync(workspace);
const alias = join(dir, 'alias');
symlinkSync(workspace, alias);
const args = ['web', '--no-open', '--workspace', alias];
if (history) {
  for (const name of ['rustx', 'rustx-execution-client', 'interactive-supervisor', 'bash-supervisor', 'workflow-renderer']) {
    writeFileSync(join(dir, name), '', { mode: 0o700 });
  }
  args.push('--binary', join(dir, 'rustx'));
} else {
  const config = join(dir, 'rustx.toml');
  writeFileSync(config, `[agent.model]
model = "local/example"
[providers.local]
protocol = "openai_chat_completions"
base_url = "http://127.0.0.1:1/v1"
api_key = "unused"
[models."local/example"]
provider = "local"
id = "example"
context_window = 128000
max_output_tokens = 4096
capabilities = { input_modalities = ["text"], output_modalities = ["text"] }
compat = { chat_reasoning_replay = "omit" }
`);
  args.push('--port', '0', '--app-server-port', '0', '--config', config, '--runtime-root', join(dir, 'runtime'));
}
let native, host;
const launcher = new Launcher(root, (spec, ...callbacks) => {
  if (spec.component === 'app-server') {
    native = spec.args;
    if (!history) return spawnOwned(spec, ...callbacks);
  }
  return { ready: Promise.resolve(spec.component === 'web' ? 'http://127.0.0.1:4243/' : 'ws://127.0.0.1:4242/'), stop: async () => {} };
}, join(dir, 'state'));
try {
  const ready = await launcher.start(parseArguments(args, root));
  assert.ok(ready && native);
  const config = JSON.parse(readFileSync(ready.hostConfigFile, 'utf8'));
  let paths;
  if (history) {
    assert.deepEqual(config.roots.map(row => row.cwd), [workspace]);
    paths = native.flatMap((flag, i) => flag === '--local-session-root' ? [native[i + 1]] : []);
  } else {
    const { startLocalWorkspaceHost } = await import(`${root}/web-console/host/workspaces.ts`);
    host = await startLocalWorkspaceHost(config);
    paths = (await host.listWorkspaces()).workspaces.map(row => row.displayPath);
    assert.deepEqual(config.initialWorkspaces ?? [], paths.length ? [alias] : []);
  }
  if (paths.length) assert.deepEqual(paths, [workspace]);
  console.log(paths.length ? 'canonical workspace admitted' : 'workspace omitted');
  if (!paths.length) process.exitCode = 10;
} finally {
  await host?.close();
  assert.equal(await launcher.settle(0), 0);
  rmSync(dir, { recursive: true, force: true });
}
