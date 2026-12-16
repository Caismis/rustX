import { startHttpMcpPeer } from './http-mcp-startup-gate.ts';
import type { Page } from '@playwright/test';
import { appServerEndpoint } from '../../../dev/src/app-server-readiness.ts';
import { drainAllWorkspaceHostRoutes, drainWorkspaceHostRoutes, startWorkspaceHost } from './workspace-host.ts';
import { spawn, type ChildProcess } from 'node:child_process';
import { createInterface } from 'node:readline';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, readFileSync, opendirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { randomBytes } from 'node:crypto';
import { fileURLToPath } from 'node:url';
const root = fileURLToPath(new URL('../../../', import.meta.url));

/** Kernel counters for this fixture's original native child, never process discovery. */
function nativeIdentity(pid: number | undefined) {
  if (process.platform !== 'linux' || pid === undefined) return undefined;
  try {
    const stat = readFileSync(`/proc/${pid}/stat`, 'utf8');
    const fields = stat.slice(stat.lastIndexOf(')') + 2).trim().split(/\s+/);
    return { pid, startToken: fields[19]!, state: fields[0]!, cpuTicks: Number(fields[11]) + Number(fields[12]) };
  } catch { return undefined; }
}
function nativeDiagnostics(identity: ReturnType<typeof nativeIdentity>) {
  if (!identity) return undefined;
  const current = nativeIdentity(identity.pid);
  if (!current || current.startToken !== identity.startToken) return { pid: identity.pid, unavailable: 'Original native process exited.' };
  try {
    const io = readFileSync(`/proc/${identity.pid}/io`, 'utf8').slice(0, 4096);
    const tasks = opendirSync(`/proc/${identity.pid}/task`);
    const waits: { tid: string; wait: string }[] = [];
    let truncated = false;
    try {
      for (let count = 0; count < 64; count++) {
        const task = tasks.readSync();
        if (!task) break;
        if (!/^\d+$/.test(task.name)) continue;
        try { waits.push({ tid: task.name, wait: readFileSync(`/proc/${identity.pid}/task/${task.name}/wchan`, 'utf8').slice(0, 128) }); }
        catch { /* A native worker may have exited during this diagnostic. */ }
      }
      truncated = tasks.readSync() !== null;
    } finally { tasks.closeSync(); }
    const after = nativeIdentity(identity.pid);
    if (!after || after.startToken !== identity.startToken) return { pid: identity.pid, unavailable: 'Original native process exited during diagnostics.' };
    return { ...current, io, waits, truncated };
  } catch { return { pid: identity.pid, unavailable: 'Native process counters unavailable.' }; }
}

function readiness(child: ChildProcess, output: 'stdout' | 'stderr', match: (line: string) => string | undefined): Promise<string> {
  return new Promise((resolveReady, reject) => {
    const lines = createInterface({ input: child[output]! });
    const timer = setTimeout(() => { lines.close(); reject(new Error('Process readiness deadline exceeded.')); }, 60_000);
    child.once('error', error => { clearTimeout(timer); lines.close(); reject(error); });
    child.once('exit', code => { clearTimeout(timer); lines.close(); reject(new Error(`Process exited before readiness: ${code}`)); });
    lines.on('line', line => { const found = match(line); if (found) { clearTimeout(timer); lines.removeAllListeners('line'); lines.on('line', () => {}); resolveReady(found); } });
  });
}
function exited(child: ChildProcess, timeoutMs = 10_000): Promise<number | null> {
  if (child.exitCode !== null || child.signalCode !== null) return Promise.resolve(child.exitCode);
  return new Promise((resolveExit, reject) => {
    const timer = setTimeout(() => {
      child.kill('SIGKILL');
      reject(new Error(`Child ${child.spawnfile} (pid ${child.pid}) failed to exit after shutdown in ${timeoutMs}ms.`));
    }, timeoutMs);
    child.once('exit', code => { clearTimeout(timer); resolveExit(code); });
  });
}
/** Local opt-in scalar telemetry only; never retain arbitrary stderr lines. */
function observeMeasurementLines(child: ChildProcess, receive: (line: string) => void) {
  let partial = '', oversized = false;
  child.stderr!.setEncoding('utf8');
  child.stderr!.on('data', (chunk: string) => {
    let at = 0;
    while (at < chunk.length) {
      const newline = chunk.indexOf('\n', at), end = newline < 0 ? chunk.length : newline;
      if (!oversized) {
        if (partial.length + end - at > 4096) { partial = ''; oversized = true; }
        else partial += chunk.slice(at, end);
      }
      if (newline < 0) break;
      if (!oversized && partial.startsWith('{')) {
        try {
          const record = JSON.parse(partial) as Record<string, unknown>;
          if (record.adapter_profile === 1 || record.kind === 'source_auth_profile' || record.kind === 'provider_measurement' || record.kind === 'provider_request_measurement') receive(partial);
        } catch { /* Ordinary non-JSON diagnostics do not enter the measurement. */ }
      }
      partial = ''; oversized = false; at = newline + 1;
    }
  });
}
export async function startDogfood(scenario = 'web_console_dogfood', measurement?: {
  line: (line: string) => void;
  process?: (process: { role: 'native' | 'provider_launcher'; pid: number }) => void;
  /** Runs after both original subprocesses exit, before fixture deletion. */
  afterExit?: () => void | Promise<void>;
}, options: { imageMcp?: boolean; handshakeSeconds?: number; emptyWorkspaceCatalog?: boolean; serverPluginImports?: boolean } = {}) {
  const directory = mkdtempSync(join(tmpdir(), 'rustx-web-console-'));
  const settings = join(directory, 'rustx.toml');
  const workspaceA = join(directory, 'A'), workspaceB = join(directory, 'B');
  mkdirSync(workspaceA); mkdirSync(workspaceB);
  const binary = process.env.RUSTX_BINARY ?? resolve(root, 'target/debug/rustx');
  const fixtureHome = join(directory, 'home'); mkdirSync(fixtureHome);
  const env = { ...process.env, HOME: fixtureHome, RUSTX_CONSOLE_FIXTURE_KEY: 'fake-provider-only' };
  const provider = spawn('uv', ['run', '--project', resolve(root, 'test-support/fake-provider'), '--frozen', 'fake-provider', '--scenario', scenario, '--port', '0'], { stdio: ['pipe', 'pipe', 'pipe'] });
  if (provider.pid !== undefined) measurement?.process?.({ role: 'provider_launcher', pid: provider.pid });
  if (measurement) observeMeasurementLines(provider, measurement.line);
  let providerErrors = ''; provider.stderr.on('data', chunk => { providerErrors = (providerErrors + String(chunk)).slice(-16_384); });
  let app: ChildProcess | undefined;
  let appIdentity: ReturnType<typeof nativeIdentity>;
  try {
    const providerUrl = await readiness(provider, 'stdout', line => {
      const message = JSON.parse(line); return message.ready ? `http://${message.host}:${message.port}` : undefined;
    });
    const chunked = scenario === 'chunked_compaction';
    const windowTokens = ['blocking_compaction', 'proactive_compaction'].includes(scenario) ? 32000 : 128000;
    const { compactionCatalog, compactionModelFields } = await import('../../../test-support/compaction-client-fixture.mts');
    const gatedModel = ['tui_multi_session', 'live_model_switch'].includes(scenario);
    const primaryModel = chunked ? 'chat-model' : gatedModel || scenario === 'mcp_startup' ? 'integration-model' : 'console-model';
    const profiles = gatedModel ? '\ndefault_profile = "high"\n[models."fixture/integration-model".profiles.high]\nrequest_params = \'{"reasoning_effort":"high"}\'\n[models."fixture/integration-model".profiles.low]\nmax_output_tokens = 1024\n' : '';
    const secondProfiles = scenario === 'live_model_switch' ? `
default_profile = "native"
[models."fixture/second-model".profiles.high]
max_output_tokens = 256
[models."fixture/second-model".profiles.native]
request_params = '{"reasoning_effort":"medium"}'
max_output_tokens = 2048
` : '';
    const catalog = chunked ? compactionCatalog(providerUrl, 'RUSTX_CONSOLE_FIXTURE_KEY') : `[providers.fixture]\nprotocol = "openai_chat_completions"\nbase_url = "${providerUrl}/v1"\napi_key = "$RUSTX_CONSOLE_FIXTURE_KEY"\n` +
      [primaryModel, 'second-model'].map(id => `\n[models."fixture/${id}"]\nprovider = "fixture"\nid = "${id}"\ncontext_window = ${windowTokens}\nmax_output_tokens = 4096\ncapabilities = { input_modalities = ["text"], output_modalities = ["text"] }\ncompat = { chat_reasoning_replay = "omit" }\n${id === primaryModel ? profiles : secondProfiles}`).join('');
    const imageMcp = options.imageMcp || ['web_chat_history', 'web_child_capabilities'].includes(scenario);
    if (imageMcp) {
      const agents = join(fixtureHome, 'rustx/.agents');
      mkdirSync(agents, { recursive: true });
      writeFileSync(join(agents, 'mcp.toml'), `[mcp_servers.image_fixture]\ntype = "stdio"\ncommand = "python3"\nargs = [${[resolve(root, 'web-console/test/e2e/image-mcp.py'), String(options.handshakeSeconds ?? 0)].map(arg => JSON.stringify(arg)).join(', ')}]\n`);
    }
    const toolSources = imageMcp ? `
[agent.tools.sources.image_fixture]
exposure = "direct"
selection = ["render_image"]
` : scenario === 'web_scripted_tools' ? `
[agent.plugins.todo]
enabled = true
` : scenario === 'web_goal_schedule_cas' ? `
[agent.plugins.goal]
enabled = true
exposure = "direct"
[agent.plugins.scheduler]
enabled = true
exposure = "direct"
` : ['web_composer_context', 'web_harness_convergence'].includes(scenario) ? `
[agent.plugins.todo]
enabled = true
[agent.plugins.goal]
enabled = true
exposure = "direct"
[agent.plugins.agent_status]
enabled = true
[agent.plugins.agent_status.time]
enabled = true
timezone = "UTC"
` : '';
    // Ask proofs and permission-mode UI stay on Plan so elevation_reason can
    // publish Allow once. Lifecycle fixtures that mutate without a browser Ask
    // use Full Access (root here and/or Workspace rustx.toml below).
    const rootApprovalMode = (chunked || ['web_composer_context', 'web_chat_history', 'web_goal_schedule_cas'].includes(scenario))
      ? 'full_access'
      : 'plan';
    // The reading fixture builds real text-only history, with no Tool calls.
    // Omit its unused Tool setup; retain all 300 durable Attempts and gates.
    const streamIdleTimeoutSeconds = scenario === 'web_timeout_retry' ? 5 : 600;
    const mode = scenario === 'web_scripted_tools' ? 'only' : scenario === 'web_reading_surface' ? 'off' : 'on';
    const builtins = scenario === 'web_reading_surface' ? '{}'
      : '{ read = "direct", write = "direct", edit = "direct", find = "direct", ls = "direct", grep = "direct", bash = "direct", present = "direct", ask_user_question = "direct" }';
    const writeSettings = (model = primaryModel, modelFields = '') => writeFileSync(settings, `approval_mode = "${rootApprovalMode}"\n` + catalog + `[model_timeout_policy]\nresponse_start_timeout_seconds = 600\nstream_idle_timeout_seconds = ${streamIdleTimeoutSeconds}\n[agent.tools]\ncodemode = "${mode}"\nbuiltin = ${builtins}\n[agent.model]\nmodel = "fixture/${model}"\n${modelFields}` + toolSources);
    writeSettings(primaryModel, chunked ? compactionModelFields : '');
    if (options.serverPluginImports) {
      writeFileSync(settings, readFileSync(settings, 'utf8') + `\n[app_server]\nenvironment_roots = ${JSON.stringify([workspaceB])}\n`);
    }
    // Automatically repairable sources (#464): the App Server repairs the User
    // document at startup and Workspace A before its first Session resolves.
    if (scenario === 'web_config_repair') {
      writeFileSync(settings, 'schema_version = 8\nlegacy_root = true\n' + readFileSync(settings, 'utf8') + '\n[agent.plugins.todo]\nenabled = true\nunknown_permission = true\n');
      writeFileSync(join(workspaceA, 'rustx.toml'), '# Workspace A\n[agent]\nfuture_trust = true\n');
    }
    if (['web_agent_continuation', 'web_child_capabilities'].includes(scenario)) {
      mkdirSync(join(workspaceA, '.agents/agents'), { recursive: true });
      writeFileSync(join(workspaceA, '.agents/agents/reviewer.toml'), 'description = "Continuable reviewer"\ninstructions = "Review requests carefully."\n' + (scenario === 'web_child_capabilities' ? '[tools]\nbuiltin = { read = "direct", write = "direct", present = "direct" }\n[tools.sources.image_fixture]\nexposure = "direct"\nselection = ["render_image"]\n' : ''));
      // Lifecycle/UI fixtures are not permission tests: Full Access lets the
      // elevated tool calls proceed without hanging on an unanswered Ask.
      writeFileSync(join(workspaceA, 'rustx.toml'), 'approval_mode = "full_access"\n[agent]\nagents = ["reviewer"]\n[agent.tools.derived]\nagents = "direct"\n');
    }
    if (scenario === 'web_large_write') {
      writeFileSync(join(workspaceA, 'rustx.toml'), 'approval_mode = "full_access"\n');
    }
    if (['web_workflow_conformance', 'web_workflow_observation', 'web_workflow_review'].includes(scenario)) {
      mkdirSync(join(workspaceA, '.agents/agents'), { recursive: true });
      mkdirSync(join(workspaceA, '.agents/workflows'), { recursive: true });
      mkdirSync(join(workspaceA, '.agents/skills/acceptance'), { recursive: true });
      writeFileSync(join(workspaceA, '.agents/agents/reviewer.toml'), 'description = "Workflow-only reviewer"\ninstructions = "Review requests carefully."\n' + (scenario === 'web_workflow_observation' ? '[tools]\nbuiltin = { read = "direct" }\n' : ''));
      writeFileSync(join(workspaceA, '.agents/workflows/review_pr.yaml'), readFileSync(resolve(root, scenario === 'web_workflow_review' ? 'web-console/test/e2e/workflow_review.yaml' : 'web-console/test/e2e/review_pr.yaml')));
      writeFileSync(join(workspaceA, '.agents/skills/acceptance/SKILL.md'), '---\nname: acceptance\ndescription: Inspect the native acceptance fixture.\n---\nUse native authority.\n');
      writeFileSync(join(workspaceA, 'rustx.toml'), 'approval_mode = "full_access"\n[agent]\nworkflows = ["review_pr"]\n');
    }
    const token = randomBytes(32).toString('base64url');
    const tokenFile = join(directory, 'socket-token'); writeFileSync(tokenFile, token, { mode: 0o600 });
    const productHostToken = randomBytes(32).toString('base64url');
    const productHostTokenFile = join(directory, 'product-host-token'); writeFileSync(productHostTokenFile, productHostToken, { mode: 0o600 });
    let appErrors = '';
    let execution: { sessionId: string; workspace: string } | undefined;
    const startApp = async (listen = 'ws://127.0.0.1:0') => {
      const args = ['app-server', '--config', settings, '--runtime-root', join(directory, 'runtime'), '--listen', listen, '--token-file', tokenFile, '--product-host-token-file', productHostTokenFile];
      if (!options.emptyWorkspaceCatalog) args.push('--local-session-root', workspaceA, '--local-session-root', workspaceB);
      if (execution) args.push('--local-execution-session', execution.sessionId, '--local-execution-workspace', execution.workspace);
      app = spawn(binary, args, { env, stdio: ['pipe', 'pipe', 'pipe'] });
      appIdentity = nativeIdentity(app.pid);
      if (app.pid !== undefined) measurement?.process?.({ role: 'native', pid: app.pid });
      if (measurement) observeMeasurementLines(app, measurement.line);
      app.stderr!.on('data', chunk => { appErrors = (appErrors + String(chunk)).slice(-16_384); });
      return readiness(app, 'stderr', appServerEndpoint);
    };
    const mcpFixtureLifetime = new AbortController();
    const mcpFixtures: Awaited<ReturnType<typeof startHttpMcpPeer>>[] = [];
    const endpoint = await startApp();
    const control = async (path: string, method = 'GET') => {
      const response = await fetch(`${providerUrl}/__control/${path}`, { method });
      if (!response.ok) throw new Error(`Provider barrier failed: ${await response.text()}`);
      return response.json();
    };
    const hostConfig = { nativeFilesystem: 'shared' as const, transportToken: token, productHostToken, endpoint: new URL(endpoint).href, metadataFile: join(directory, 'workspaces.json') };
    const workspaceHost = await startWorkspaceHost(hostConfig);
    if (!options.emptyWorkspaceCatalog) {
      const catalog = await workspaceHost.host.listWorkspaces();
      for (const row of catalog.workspaces) await workspaceHost.host.renameWorkspace(catalog, row.id, `Workspace ${row.displayName}`);
    }
    const hostConfigFile = join(directory, 'host-config.json');
    writeFileSync(hostConfigFile, JSON.stringify(hostConfig), { mode: 0o600 });
    const startOnSameEndpoint = async () => {
      const restarted = await startApp(endpoint);
      if (new URL(restarted).href !== new URL(endpoint).href) throw new Error('Fixture restart changed the native endpoint.');
    };
    const restartApp = async (whileStopped?: () => void) => {
      app!.kill('SIGTERM');
      await exited(app!);
      whileStopped?.();
      await startOnSameEndpoint();
    };
    async function serveMcpPeer(catalog: (cursor: string | undefined) => unknown) {
      const peer = await startHttpMcpPeer(mcpFixtureLifetime.signal, catalog);
      mcpFixtures.push(peer);
      return peer;
    }
    return { automaticTitles: scenario.startsWith('web_session_title_'), hostConfigFile, fixtureHome, workspaceHost, workspaceHostUrl: workspaceHost.url, directory, endpoint, token, tokenFile, workspaceA, workspaceB, providerUrl, settings, writeSettings, control,
      gate: (name: string, timeoutMs = 30_000) => control(`observations/await?kind=gate_reached&name=${name}&timeoutMs=${timeoutMs}`),
      release: (name: string) => control(`gates/${name}/release`, 'POST'),
      diagnostics: () => ({ providerErrors, appErrors, native: nativeDiagnostics(appIdentity) }),
      restartApp,
      async serveMcpCatalog(catalog: (cursor: string | undefined) => unknown) {
        return (await serveMcpPeer(catalog)).url;
      },
      serveMcpPeer,
      /** Model-tool fixtures enroll the exact Session through trusted startup. */
      async bindExecution(sessionId: string, workspace: string) {
        execution = { sessionId, workspace };
        await restartApp();
      },
      /** Public creation materializes defaults. Seed inherited intent only
       * before the browser connects, with the native owner physically stopped. */
      async seedInheritedSession(modelFields: string) {
        const { AppServerHost } = await import('../../../tui/src/app-server/host');
        const remote = await AppServerHost.connectRemote({ endpoint, token });
        let id: string;
        try { id = (await remote.createSession({ cwd: workspaceA })).session.id; await remote.renameSession(id, 'New session'); }
        finally { await remote.shutdown(); }
        app!.kill('SIGTERM');
        await exited(app!);
        const catalogPath = join(directory, 'runtime/sessions/catalog.json');
        const catalog = JSON.parse(readFileSync(catalogPath, 'utf8'));
        if (!catalog.sessions[id].state.model) throw new Error('New Session must materialize its default before inherited fixture setup.');
        delete catalog.sessions[id].state.model;
        writeFileSync(catalogPath, JSON.stringify(catalog));
        writeSettings(primaryModel, modelFields);
        await startOnSameEndpoint();
        return id;
      },
      async stop(check = true) {
        try {
          const report = await control('shutdown', 'POST');
          // Product Host observers and terminals settle through the live native
          // connection; retire that ownership before terminating its server.
          // Retire routed page proxies first so in-flight forwards finish
          // against a listening server instead of racing the close.
          await drainAllWorkspaceHostRoutes();
          await workspaceHost.stop();
          app!.kill('SIGTERM'); provider.stdin.end();
          // Allow the App Server its 30-second drain budget and time to exit.
          const [providerCode] = await Promise.all([exited(provider), exited(app!, 35_000)]);
          await measurement?.afterExit?.();
          if (check && (!report.ok || providerCode !== 0)) throw new Error(`Provider scenario not satisfied (exit ${providerCode}): ${JSON.stringify(report)}`);
          return report;
        } finally {
          try { await workspaceHost.stop(); }
          finally {
            app?.kill('SIGTERM'); provider.kill('SIGTERM');
            mcpFixtureLifetime.abort(new Error('Dogfood fixture settled'));
            try { await Promise.all(mcpFixtures.map(peer => peer.close())); }
            finally { rmSync(directory, { recursive: true, force: true }); }
          }
        }
      },
    };
  } catch (error) { app?.kill(); provider.kill(); rmSync(directory, { recursive: true, force: true }); throw new Error(`${String(error)}\n${providerErrors}`); }
}

/** Retire the browser proxy before the Host it forwards to. Already running
 * Node route callbacks must finish while their Host and native owner are live. */
export async function stopDogfoodPage(page: Page, fixture: Pick<Awaited<ReturnType<typeof startDogfood>>, 'stop'>, check = true) {
  let report: Awaited<ReturnType<typeof fixture.stop>>;
  try { await drainWorkspaceHostRoutes(page); await page.unrouteAll({ behavior: 'wait' }); }
  finally {
    try { await page.close(); }
    finally { report = await fixture.stop(check); }
  }
  return report;
}
