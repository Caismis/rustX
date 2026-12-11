#!/usr/bin/env -S node --experimental-transform-types
import { existsSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { teardownRun, verifyProcessOwnership, type ProcessIdentity } from './teardown.ts';

function parseArgs(argv: string[]) {
  let statePath: string | undefined;
  let keepRunDir = false;
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--state' && argv[i + 1]) statePath = resolve(argv[++i]);
    else if (argv[i] === '--keep-run-dir') keepRunDir = true;
  }
  if (!statePath) throw new Error('Usage: cleanup.ts --state <path/to/state.json>');
  return { statePath, keepRunDir };
}

interface SavedState {
  status?: 'launching' | 'ready';
  pendingSpawn?: 'dogfood' | 'web' | null;
  runId: string;
  instanceId?: string;
  runDir?: string;
  launcherProcess?: ProcessIdentity;
  webProcess?: ProcessIdentity;
  dogfoodProcess?: ProcessIdentity;
}

const { statePath, keepRunDir } = parseArgs(process.argv.slice(2));
if (!existsSync(statePath)) {
  console.log(JSON.stringify({
    ok: true,
    alreadyCleaned: true,
    note: `State file already removed: ${statePath}`,
  }, null, 2));
  process.exit(0);
}

const state = JSON.parse(readFileSync(statePath, 'utf8')) as SavedState;
let unaccountedSpawn: string | null = null;

if (state.status === 'launching') {
  if (!state.launcherProcess || verifyProcessOwnership(state.launcherProcess).owned) {
    console.error(JSON.stringify({
      ok: false,
      error: 'Launch is still in progress; refusing to release an active launching reservation',
      runId: state.runId,
      instanceId: state.instanceId,
      launcherPid: state.launcherProcess?.pid ?? null,
    }, null, 2));
    process.exit(1);
  }
  if (state.pendingSpawn) {
    unaccountedSpawn = state.pendingSpawn;
  }
}

const result = await teardownRun(
  {
    runId: state.runId,
    instanceId: state.instanceId,
    runDir: state.runDir,
    stateFile: statePath,
    webProcess: state.webProcess,
    dogfoodProcess: state.dogfoodProcess,
  },
  {
    keepRunDir: keepRunDir || unaccountedSpawn !== null,
    removeStateFile: unaccountedSpawn === null,
  },
);

if (unaccountedSpawn !== null) {
  console.error(JSON.stringify({
    ok: false,
    incomplete: true,
    error: `Launcher exited mid-spawn (${unaccountedSpawn}) before persisting its child PID; stopped known children and preserved reservation`,
    runId: state.runId,
    instanceId: state.instanceId,
    stopped: result.stopped,
    removedRunDir: result.removedRunDir,
    removedStateFile: result.removedStateFile,
  }, null, 2));
  process.exit(1);
}

console.log(JSON.stringify(result, null, 2));
