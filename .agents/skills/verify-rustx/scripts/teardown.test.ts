import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import assert from 'node:assert/strict';
import test from 'node:test';
import { hasFixtureWorkspaces } from './catalog.ts';
import { launchInstance } from './launch.ts';
import {
  captureProcessIdentity,
  isAlive,
  teardownRun,
  writeRunDirOwnerMarker,
} from './teardown.ts';

const scriptsDir = import.meta.dirname;

test('readiness binds workspace labels to the exact IDs from the launched Host', () => {
  const a = { id: 'a', displayName: 'Workspace A' };
  const b = { id: 'b', displayName: 'Workspace B' };
  const expected = { authorityId: 'host', endpoint: 'ws://127.0.0.1:1234/', workspaces: [a, b] };
  assert.ok(hasFixtureWorkspaces({ ...expected, workspaces: [b, a] }, expected));
  assert.ok(!hasFixtureWorkspaces({ ...expected, authorityId: 'other' }, expected));
  assert.ok(!hasFixtureWorkspaces({ ...expected, endpoint: 'ws://127.0.0.1:5678/' }, expected));
  for (const workspaces of [
    [a], [a, a], [a, { ...b, id: a.id }], [{ ...a, id: b.id }, { ...b, id: a.id }],
    [a, { ...b, id: 'other' }], [a, b, a],
  ]) assert.ok(!hasFixtureWorkspaces({ ...expected, workspaces }, expected));
});

function spawnSleeper(tag: string) {
  const child = spawn(
    process.execPath,
    ['-e', `process.title = ${JSON.stringify(tag)}; setInterval(() => {}, 1000);`, tag],
    { detached: true, stdio: 'ignore' },
  );
  child.unref();
  return child;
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
        reject(new Error('Failed to allocate port'));
        return;
      }
      const { port } = addr;
      srv.close(() => resolvePort(port));
    });
  });
}

test('teardownRun stops both owned processes, removes owned runDir and stateFile, and is idempotent on repeat cleanup', async () => {
  const runId = `test-owned-${Date.now()}`;
  const instanceId = 'inst-1';
  const runDir = join(tmpdir(), `verify-rustx-${runId}`);
  const stateFile = join(tmpdir(), `verify-rustx-state-${runId}.json`);
  mkdirSync(runDir, { recursive: true });
  writeRunDirOwnerMarker(runDir, runId, instanceId);

  const web = spawnSleeper('fake-vite-preview');
  const dogfood = spawnSleeper('fake-dogfood.ts');
  try {
    const webProcess = captureProcessIdentity(web.pid, 'fake-vite-preview');
    const dogfoodProcess = captureProcessIdentity(dogfood.pid, 'fake-dogfood.ts');
    assert.ok(webProcess && dogfoodProcess);

    writeFileSync(stateFile, JSON.stringify({ runId, instanceId, runDir, webProcess, dogfoodProcess }), 'utf8');

    const first = JSON.parse(
      execFileSync(process.execPath, [resolve(scriptsDir, 'cleanup.ts'), '--state', stateFile], { encoding: 'utf8' }),
    );
    assert.equal(first.ok, true);
    assert.equal(first.removedRunDir, true);
    assert.equal(first.removedStateFile, true);
    assert.equal(existsSync(runDir), false);
    assert.equal(existsSync(stateFile), false);
    assert.equal(isAlive(web.pid!), false);
    assert.equal(isAlive(dogfood.pid!), false);

    const second = JSON.parse(
      execFileSync(process.execPath, [resolve(scriptsDir, 'cleanup.ts'), '--state', stateFile], { encoding: 'utf8' }),
    );
    assert.equal(second.ok, true);
    assert.equal(second.alreadyCleaned, true);
  } finally {
    try { if (web.pid) process.kill(-web.pid, 'SIGKILL'); } catch {}
    try { if (dogfood.pid) process.kill(-dogfood.pid, 'SIGKILL'); } catch {}
    rmSync(runDir, { recursive: true, force: true });
    rmSync(stateFile, { force: true });
  }
});

test('teardownRun refuses to kill a mismatched/reused PID or delete an unowned or mismatched-instance directory', async () => {
  const bystander = spawnSleeper('unrelated-bystander');
  const foreignDir = mkdtempSync(join(tmpdir(), 'not-verify-rustx-'));
  const otherRunId = `inst-mismatch-${Date.now()}`;
  const otherInstanceDir = join(tmpdir(), `verify-rustx-${otherRunId}`);
  mkdirSync(otherInstanceDir, { recursive: true });
  writeRunDirOwnerMarker(otherInstanceDir, otherRunId, 'owner-instance-A');

  try {
    const real = captureProcessIdentity(bystander.pid, 'unrelated-bystander');
    assert.ok(real);
    const staleIdentity = {
      pid: real.pid,
      startId: `${real.startId}-stale`,
      commandHint: 'vite',
    };
    const result = await teardownRun(
      {
        runId: 'stale-run',
        runDir: foreignDir,
        webProcess: staleIdentity,
      },
      { removeStateFile: false },
    );
    assert.equal(isAlive(bystander.pid!), true);
    assert.match(result.stopped[0], /skipped/);
    assert.equal(result.removedRunDir, false);
    assert.equal(existsSync(foreignDir), true);

    const wrongInstance = await teardownRun(
      {
        runId: otherRunId,
        instanceId: 'wrong-instance-B',
        runDir: otherInstanceDir,
      },
      { removeStateFile: false },
    );
    assert.equal(wrongInstance.removedRunDir, false);
    assert.equal(existsSync(otherInstanceDir), true);
  } finally {
    try { if (bystander.pid) process.kill(-bystander.pid, 'SIGKILL'); } catch {}
    rmSync(foreignDir, { recursive: true, force: true });
    rmSync(otherInstanceDir, { recursive: true, force: true });
  }
});

test('launchInstance stops both vite preview and dogfood and removes reserved scratch/state on post-readiness state-write failure', async () => {
  const runId = `post-ready-fail-${Date.now()}`;
  const runDir = join(tmpdir(), `verify-rustx-${runId}`);
  const stateFile = join(tmpdir(), `verify-rustx-state-${runId}.json`);
  const port = await allocatePort();

  await assert.rejects(
    () =>
      launchInstance({
        scenario: 'web_large_write',
        runId,
        port,
        statePath: stateFile,
        writeFinalState: () => {
          throw new Error('EACCES: simulated post-readiness state-write failure');
        },
      }),
    /EACCES: simulated post-readiness state-write failure/,
  );

  assert.equal(existsSync(runDir), false);
  assert.equal(existsSync(stateFile), false);

  let previewReachable = false;
  try {
    await fetch(`http://127.0.0.1:${port}`);
    previewReachable = true;
  } catch {
    previewReachable = false;
  }
  assert.equal(previewReachable, false, 'vite preview must be stopped after post-readiness state-file write failure');
});

test('second launch with duplicate --run-id or duplicate --state fails atomically without touching first run processes, state, or logs', () => {
  const runId = `dup-guard-${Date.now()}`;
  const runDir = join(tmpdir(), `verify-rustx-${runId}`);
  const stateFile = join(tmpdir(), `verify-rustx-state-${runId}.json`);
  const secondStateFile = join(tmpdir(), `verify-rustx-state-${runId}-other.json`);
  const secondRunId = `${runId}-other`;
  const secondRunDir = join(tmpdir(), `verify-rustx-${secondRunId}`);

  try {
    const first = JSON.parse(
      execFileSync(
        process.execPath,
        [resolve(scriptsDir, 'launch.ts'), '--scenario', 'web_large_write', '--run-id', runId, '--state', stateFile],
        { encoding: 'utf8' },
      ),
    );
    const originalStateText = readFileSync(stateFile, 'utf8');
    const originalDogfoodOut = readFileSync(join(runDir, 'dogfood.out.log'), 'utf8');
    assert.ok(originalDogfoodOut.length > 0);

    assert.throws(
      () =>
        execFileSync(
          process.execPath,
          [resolve(scriptsDir, 'launch.ts'), '--scenario', 'web_large_write', '--run-id', runId, '--state', secondStateFile],
          { encoding: 'utf8', stdio: 'pipe' },
        ),
      /Run directory already exists/,
    );
    assert.equal(existsSync(secondStateFile), false);

    assert.throws(
      () =>
        execFileSync(
          process.execPath,
          [resolve(scriptsDir, 'launch.ts'), '--scenario', 'web_large_write', '--run-id', secondRunId, '--state', stateFile],
          { encoding: 'utf8', stdio: 'pipe' },
        ),
      /State file already exists/,
    );
    assert.equal(existsSync(secondRunDir), false);

    assert.equal(isAlive(first.dogfoodPid), true);
    assert.equal(isAlive(first.webPid), true);
    assert.equal(readFileSync(stateFile, 'utf8'), originalStateText);
    assert.equal(readFileSync(join(runDir, 'dogfood.out.log'), 'utf8'), originalDogfoodOut);

    const doctor = JSON.parse(
      execFileSync(process.execPath, [resolve(scriptsDir, 'doctor.ts'), '--state', stateFile], { encoding: 'utf8' }),
    );
    assert.equal(doctor.ok, true);
  } finally {
    if (existsSync(stateFile)) {
      execFileSync(process.execPath, [resolve(scriptsDir, 'cleanup.ts'), '--state', stateFile], { encoding: 'utf8' });
    }
    rmSync(secondStateFile, { force: true });
    rmSync(secondRunDir, { recursive: true, force: true });
  }
});

test('cleanup refuses to release an active launching reservation so the owner can finish publishing or cancel cleanly', async () => {
  const publishRunId = `launching-publish-${Date.now()}`;
  const publishStateFile = join(tmpdir(), `verify-rustx-state-${publishRunId}.json`);
  const publishRunDir = join(tmpdir(), `verify-rustx-${publishRunId}`);

  try {
    let cleanupAttemptedDuringLaunch = false;
    const launched = await launchInstance({
      scenario: 'web_large_write',
      runId: publishRunId,
      statePath: publishStateFile,
      afterReserve: ({ stateFile, runDir }) => {
        cleanupAttemptedDuringLaunch = true;
        assert.throws(
          () =>
            execFileSync(process.execPath, [resolve(scriptsDir, 'cleanup.ts'), '--state', stateFile], {
              encoding: 'utf8',
              stdio: 'pipe',
            }),
          /Launch is still in progress/,
        );
        assert.equal(existsSync(stateFile), true);
        assert.equal(existsSync(runDir), true);
        const reserved = JSON.parse(readFileSync(stateFile, 'utf8'));
        assert.equal(reserved.status, 'launching');
      },
    });
    assert.equal(cleanupAttemptedDuringLaunch, true);
    assert.equal(launched.status, 'ready');
    const published = JSON.parse(readFileSync(publishStateFile, 'utf8'));
    assert.equal(published.status, 'ready');
    assert.equal(isAlive(launched.dogfoodPid!), true);
    assert.equal(isAlive(launched.webPid!), true);

    const cleaned = JSON.parse(
      execFileSync(process.execPath, [resolve(scriptsDir, 'cleanup.ts'), '--state', publishStateFile], {
        encoding: 'utf8',
      }),
    );
    assert.equal(cleaned.ok, true);
    assert.equal(cleaned.removedRunDir, true);
    assert.equal(cleaned.removedStateFile, true);
    assert.equal(existsSync(publishRunDir), false);
    assert.equal(existsSync(publishStateFile), false);
    assert.equal(isAlive(launched.dogfoodPid!), false);
    assert.equal(isAlive(launched.webPid!), false);
  } finally {
    if (existsSync(publishStateFile)) {
      try {
        execFileSync(process.execPath, [resolve(scriptsDir, 'cleanup.ts'), '--state', publishStateFile], {
          encoding: 'utf8',
        });
      } catch {}
    }
    rmSync(publishRunDir, { recursive: true, force: true });
    rmSync(publishStateFile, { force: true });
  }

  const cancelRunId = `launching-cancel-${Date.now()}`;
  const cancelStateFile = join(tmpdir(), `verify-rustx-state-${cancelRunId}.json`);
  const cancelRunDir = join(tmpdir(), `verify-rustx-${cancelRunId}`);

  await assert.rejects(
    () =>
      launchInstance({
        scenario: 'web_large_write',
        runId: cancelRunId,
        statePath: cancelStateFile,
        afterReserve: ({ stateFile, runDir }) => {
          assert.throws(
            () =>
              execFileSync(process.execPath, [resolve(scriptsDir, 'cleanup.ts'), '--state', stateFile], {
                encoding: 'utf8',
                stdio: 'pipe',
              }),
            /Launch is still in progress/,
          );
          assert.equal(existsSync(stateFile), true);
          assert.equal(existsSync(runDir), true);
          throw new Error('simulated owner cancellation after reservation');
        },
      }),
    /simulated owner cancellation after reservation/,
  );
  assert.equal(existsSync(cancelRunDir), false);
  assert.equal(existsSync(cancelStateFile), false);
});

test('cleanup recovers and stops detached children when launch.ts is SIGKILLed after spawning before ready, and preserves unrecoverable mid-spawn reservations', async () => {
  const runId = `sigkill-recover-${Date.now()}`;
  const stateFile = join(tmpdir(), `verify-rustx-state-${runId}.json`);
  const runDir = join(tmpdir(), `verify-rustx-${runId}`);

  const launcher = spawn(
    process.execPath,
    [resolve(scriptsDir, 'launch.ts'), '--scenario', 'web_large_write', '--run-id', runId, '--state', stateFile],
    { stdio: 'ignore' },
  );

  let savedLaunching: { status?: string; dogfoodProcess?: { pid: number }; webProcess?: { pid: number } } | undefined;
  try {
    const deadline = Date.now() + 30_000;
    while (Date.now() < deadline) {
      if (existsSync(stateFile)) {
        try {
          const parsed = JSON.parse(readFileSync(stateFile, 'utf8'));
          if (parsed.status === 'launching' && parsed.dogfoodProcess?.pid) {
            savedLaunching = parsed;
            break;
          }
        } catch {}
      }
      await new Promise(r => setTimeout(r, 50));
    }
    assert.ok(savedLaunching?.dogfoodProcess?.pid, 'expected dogfoodProcess to be persisted before ready');

    process.kill(launcher.pid!, 'SIGKILL');
    await new Promise<void>(resolveExit => {
      if (launcher.exitCode !== null || launcher.signalCode !== null) resolveExit();
      else launcher.once('exit', () => resolveExit());
    });

    assert.equal(isAlive(savedLaunching.dogfoodProcess.pid), true);

    const cleaned = JSON.parse(
      execFileSync(process.execPath, [resolve(scriptsDir, 'cleanup.ts'), '--state', stateFile], { encoding: 'utf8' }),
    );
    assert.equal(cleaned.ok, true);
    assert.equal(cleaned.removedRunDir, true);
    assert.equal(cleaned.removedStateFile, true);
    assert.equal(existsSync(runDir), false);
    assert.equal(existsSync(stateFile), false);
    assert.equal(isAlive(savedLaunching.dogfoodProcess.pid), false);
  } finally {
    try { if (launcher.pid) process.kill(launcher.pid, 'SIGKILL'); } catch {}
    try { if (savedLaunching?.dogfoodProcess?.pid) process.kill(-savedLaunching.dogfoodProcess.pid, 'SIGKILL'); } catch {}
    try { if (savedLaunching?.webProcess?.pid) process.kill(-savedLaunching.webProcess.pid, 'SIGKILL'); } catch {}
    rmSync(runDir, { recursive: true, force: true });
    rmSync(stateFile, { force: true });
  }

  const midSpawnRunId = `mid-spawn-${Date.now()}`;
  const midSpawnRunDir = join(tmpdir(), `verify-rustx-${midSpawnRunId}`);
  const midSpawnStateFile = join(tmpdir(), `verify-rustx-state-${midSpawnRunId}.json`);
  mkdirSync(midSpawnRunDir, { recursive: true });
  writeRunDirOwnerMarker(midSpawnRunDir, midSpawnRunId, 'inst-mid-spawn');
  try {
    writeFileSync(
      midSpawnStateFile,
      JSON.stringify({
        status: 'launching',
        pendingSpawn: 'web',
        runId: midSpawnRunId,
        instanceId: 'inst-mid-spawn',
        runDir: midSpawnRunDir,
        launcherProcess: { pid: 999999, startId: 'linux:dead', commandHint: '' },
      }),
      'utf8',
    );
    assert.throws(
      () =>
        execFileSync(process.execPath, [resolve(scriptsDir, 'cleanup.ts'), '--state', midSpawnStateFile], {
          encoding: 'utf8',
          stdio: 'pipe',
        }),
      /Launcher exited mid-spawn \(web\)/,
    );
    assert.equal(existsSync(midSpawnRunDir), true);
    assert.equal(existsSync(midSpawnStateFile), true);
  } finally {
    rmSync(midSpawnRunDir, { recursive: true, force: true });
    rmSync(midSpawnStateFile, { force: true });
  }
});
