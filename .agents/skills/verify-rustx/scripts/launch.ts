#!/usr/bin/env -S node --experimental-transform-types
import { spawn, execFileSync } from 'node:child_process';
import { createServer } from 'node:net';
import { closeSync, existsSync, mkdirSync, openSync, readFileSync, renameSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { tmpdir } from 'node:os';
import { randomBytes, randomUUID } from 'node:crypto';
import {
  captureProcessIdentity,
  isOwnedStateFile,
  teardownRun,
  writeRunDirOwnerMarker,
  type ProcessIdentity,
} from './teardown.ts';

import { type Catalog, hasFixtureWorkspaces, readCatalog } from './catalog.ts';

const repoRoot = resolve(import.meta.dirname, '../../../..');
const webDir = resolve(repoRoot, 'web-console');

export interface LaunchOptions {
  scenario: string;
  runId: string;
  port?: number;
  statePath?: string;
  afterReserve?: (reservation: { stateFile: string; runDir: string; runId: string; instanceId: string }) => Promise<void> | void;
  writeFinalState?: (stateFile: string, state: Record<string, unknown>) => void;
}

function parseArgs(argv: string[]): LaunchOptions {
  let scenario = 'web_large_write';
  let runId = `${new Date().toISOString().replace(/[:.]/g, '-')}-${randomBytes(3).toString('hex')}`;
  let port: number | undefined;
  let statePath: string | undefined;
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--scenario') scenario = argv[++i] ?? scenario;
    else if (arg === '--run-id') runId = argv[++i] ?? runId;
    else if (arg === '--port') port = Number(argv[++i]);
    else if (arg === '--state') statePath = argv[++i];
    else if (arg === '--help' || arg === '-h') {
      console.log('Usage: launch.ts [--scenario <name>] [--run-id <id>] [--port <port>] [--state <path>]');
      process.exit(0);
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return { scenario, runId, port, statePath };
}

function validateRunId(runId: string): void {
  if (!/^[A-Za-z0-9._-]+$/.test(runId) || runId === '.' || runId === '..') {
    throw new Error(`Invalid --run-id "${runId}": use only [A-Za-z0-9._-]`);
  }
}

function allocatePort(): Promise<number> {
  return new Promise((resolvePort, reject) => {
    const srv = createServer();
    srv.unref();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const addr = srv.address();
      if (!addr || typeof addr === 'string') {
        srv.close();
        reject(new Error('Failed to allocate TCP port'));
        return;
      }
      const { port } = addr;
      srv.close(() => resolvePort(port));
    });
  });
}

async function waitForHttpAndHost(webUrl: string, fixture: Omit<Catalog, 'authorityId'>,
  authorityFile: string, web: ReturnType<typeof spawn>, timeoutMs = 30_000) {
  const deadline = Date.now() + timeoutMs;
  let lastError = 'not ready';
  while (Date.now() < deadline) {
    if (web.exitCode !== null || web.signalCode) throw new Error('Vite preview exited before readiness');
    try {
      const expected = { ...fixture, authorityId: readFileSync(authorityFile, 'utf8') };
      const htmlRes = await fetch(webUrl);
      const html = await htmlRes.text();
      if (htmlRes.ok && html.includes('<title>rustX</title>')) {
        const catalog = await readCatalog(webUrl);
        if (hasFixtureWorkspaces(catalog, expected)) return { catalog, expected };
        lastError = `workspace catalog incomplete: ${JSON.stringify(catalog)}`;
      } else {
        lastError = `web root status ${htmlRes.status}`;
      }
    } catch (err) {
      lastError = String(err);
    }
    await new Promise(r => setTimeout(r, 250));
  }
  throw new Error(`Web + Product Host did not become ready at ${webUrl}: ${lastError}`);
}

export async function launchInstance(options: LaunchOptions) {
  const { scenario, runId, port: requestedPort, statePath: requestedState } = options;
  validateRunId(runId);

  const rustxBinary = process.env.RUSTX_BINARY ?? resolve(repoRoot, 'target/debug/rustx');
  const binStat = statSync(rustxBinary);
  const gitHead = execFileSync('git', ['-C', repoRoot, 'rev-parse', 'HEAD'], { encoding: 'utf8' }).trim();

  const instanceId = randomUUID();
  const runDir = join(tmpdir(), `verify-rustx-${runId}`);
  const stateFile = requestedState ? resolve(requestedState) : join(runDir, 'state.json');

  let reservedRunDir = false;
  let reservedStateFile = false;
  let dogfoodProcess: ProcessIdentity | undefined;
  let webProcess: ProcessIdentity | undefined;

  try {
    try {
      mkdirSync(runDir, { mode: 0o700 });
      reservedRunDir = true;
    } catch (err) {
      const code = (err as NodeJS.ErrnoException).code;
      if (code === 'EEXIST') {
        throw new Error(`Run directory already exists for --run-id "${runId}" (${runDir}). Use a unique --run-id or clean up the previous run first.`);
      }
      throw err;
    }

    writeRunDirOwnerMarker(runDir, runId, instanceId);

    const launcherProcess = captureProcessIdentity(process.pid, '');

    const writeLaunchingState = (patch: {
      pendingSpawn: 'dogfood' | 'web' | null;
      dogfoodProcess?: ProcessIdentity;
      webProcess?: ProcessIdentity;
    }) => {
      if (!isOwnedStateFile(stateFile, runId, instanceId)) {
        throw new Error(`Lost ownership of reserved state file ${stateFile}`);
      }
      const tmpState = join(dirname(stateFile), `.${instanceId}.tmp`);
      writeFileSync(
        tmpState,
        JSON.stringify(
          {
            status: 'launching',
            runId,
            instanceId,
            runDir,
            launcherProcess,
            pendingSpawn: patch.pendingSpawn,
            dogfoodProcess: patch.dogfoodProcess,
            webProcess: patch.webProcess,
          },
          null,
          2,
        ) + '\n',
        { mode: 0o600 },
      );
      renameSync(tmpState, stateFile);
    };

    try {
      const reservationFd = openSync(stateFile, 'wx', 0o600);
      writeFileSync(
        reservationFd,
        JSON.stringify(
          { status: 'launching', runId, instanceId, runDir, launcherProcess, pendingSpawn: null },
          null,
          2,
        ) + '\n',
        'utf8',
      );
      closeSync(reservationFd);
      reservedStateFile = true;
    } catch (err) {
      const code = (err as NodeJS.ErrnoException).code;
      if (code === 'EEXIST') {
        throw new Error(`State file already exists (${stateFile}). Refusing to overwrite an active or uncleaned run.`);
      }
      throw err;
    }

    if (options.afterReserve) {
      await options.afterReserve({ stateFile, runDir, runId, instanceId });
    }

    const dogfoodOutLog = join(runDir, 'dogfood.out.log');
    const dogfoodLog = join(runDir, 'dogfood.log');
    const webLog = join(runDir, 'web.log');

    const dogfoodOutFd = openSync(dogfoodOutLog, 'wx', 0o600);
    const dogfoodErrFd = openSync(dogfoodLog, 'wx', 0o600);
    writeLaunchingState({ pendingSpawn: 'dogfood' });
    const dogfood = spawn(
      process.execPath,
      [resolve(webDir, 'scripts/dogfood.ts'), scenario],
      {
        cwd: webDir,
        detached: true,
        stdio: ['ignore', dogfoodOutFd, dogfoodErrFd],
        env: { ...process.env, RUSTX_BINARY: rustxBinary },
      },
    );
    closeSync(dogfoodOutFd);
    closeSync(dogfoodErrFd);
    dogfoodProcess = captureProcessIdentity(dogfood.pid, 'dogfood.ts');
    writeLaunchingState({ pendingSpawn: null, dogfoodProcess });

    const dogfoodManifest = await (async () => {
      const deadline = Date.now() + 60_000;
      while (Date.now() < deadline) {
        if (dogfood.exitCode !== null) {
          throw new Error(`dogfood.ts exited early (${dogfood.exitCode}). See ${dogfoodLog}`);
        }
        if (existsSync(dogfoodOutLog)) {
          const text = readFileSync(dogfoodOutLog, 'utf8');
          const end = text.indexOf('\n}\n');
          if (end >= 0) {
            const parsed = JSON.parse(text.slice(0, end + 2));
            if (parsed.endpoint && parsed.hostConfigFile) return parsed;
          }
        }
        await new Promise(r => setTimeout(r, 150));
      }
      throw new Error(`dogfood.ts timed out after 60s. See ${dogfoodLog}`);
    })();

    dogfood.unref();

    const webPort = requestedPort ?? await allocatePort();
    const webUrl = `http://127.0.0.1:${webPort}`;
    const webOutFd = openSync(webLog, 'wx', 0o600);
    const authorityFile = join(runDir, 'preview-authority');
    const viteBin = resolve(webDir, 'node_modules/.bin/vite');
    writeLaunchingState({ pendingSpawn: 'web', dogfoodProcess });
    const web = spawn(
      viteBin,
      ['preview', '--host', '127.0.0.1', '--port', String(webPort), '--strictPort'],
      {
        cwd: webDir,
        detached: true,
        stdio: ['ignore', webOutFd, webOutFd],
        env: { ...process.env, RUSTX_WORKSPACE_HOST_CONFIG: dogfoodManifest.hostConfigFile,
          RUSTX_VERIFY_HOST_AUTHORITY_FILE: authorityFile },
      },
    );
    closeSync(webOutFd);
    webProcess = captureProcessIdentity(web.pid, 'vite');
    web.unref();
    writeLaunchingState({ pendingSpawn: null, dogfoodProcess, webProcess });

    const { catalog, expected } = await waitForHttpAndHost(webUrl, dogfoodManifest.fixtureCatalog, authorityFile, web);
    const fixtureDir = resolve(dogfoodManifest.settings, '..');
    const state = {
      status: 'ready',
      runId,
      instanceId,
      scenario,
      startedAt: new Date().toISOString(),
      gitHead,
      rustxBinary,
      rustxBinaryMtime: binStat.mtime.toISOString(),
      runDir,
      fixtureDir,
      runtimeRoot: join(fixtureDir, 'runtime'),
      dogfoodPid: dogfood.pid,
      webPid: web.pid,
      launcherProcess,
      dogfoodProcess,
      webProcess,
      webPort,
      webUrl,
      dogfoodLog,
      webLog,
      ...dogfoodManifest,
      fixtureCatalog: expected,
      workspaces: catalog.workspaces,
    };
    if (!isOwnedStateFile(stateFile, runId, instanceId)) {
      throw new Error(`Lost ownership of reserved state file ${stateFile} before publish`);
    }
    const writer = options.writeFinalState ?? ((file, data) => {
      const tmpState = join(dirname(file), `.${instanceId}.final.tmp`);
      writeFileSync(tmpState, JSON.stringify(data, null, 2) + '\n', { mode: 0o600 });
      renameSync(tmpState, file);
    });
    writer(stateFile, state);
    return { stateFile, ...state };
  } catch (error) {
    await teardownRun(
      {
        runId,
        instanceId,
        runDir: reservedRunDir ? runDir : undefined,
        stateFile: reservedStateFile ? stateFile : undefined,
        dogfoodProcess,
        webProcess,
      },
      { keepRunDir: false, removeStateFile: reservedStateFile },
    );
    throw error;
  }
}

if (import.meta.url === `file://${process.argv[1]}`) {
  try {
    const result = await launchInstance(parseArgs(process.argv.slice(2)));
    console.log(JSON.stringify(result, null, 2));
    process.exit(0);
  } catch (error) {
    console.error(String(error));
    process.exit(1);
  }
}
