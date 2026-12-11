import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, rmSync, unlinkSync, writeFileSync } from 'node:fs';
import { basename, join, resolve } from 'node:path';
import { tmpdir } from 'node:os';

export const RUN_DIR_OWNER_MARKER = '.verify-rustx-owner.json';

export interface ProcessIdentity {
  pid: number;
  startId: string;
  commandHint: string;
}

export interface TeardownRecord {
  runId: string;
  instanceId?: string;
  runDir?: string;
  stateFile?: string;
  webProcess?: ProcessIdentity;
  dogfoodProcess?: ProcessIdentity;
}

export interface TeardownResult {
  ok: true;
  runId: string;
  stopped: string[];
  removedRunDir: boolean;
  removedStateFile: boolean;
  evidencePreserved: string;
}

function readLinuxProcessInfo(pid: number): { startId: string; cmdline: string } | undefined {
  const statPath = `/proc/${pid}/stat`;
  if (!existsSync(statPath)) return undefined;
  const stat = readFileSync(statPath, 'utf8');
  const commEnd = stat.lastIndexOf(')');
  if (commEnd < 0) return undefined;
  const fieldsAfterComm = stat.slice(commEnd + 2).trim().split(/\s+/);
  const procState = fieldsAfterComm[0];
  if (procState === 'Z' || procState === 'X') return undefined;
  const startTicks = fieldsAfterComm[19];
  if (!startTicks) return undefined;
  let cmdline = '';
  try {
    cmdline = readFileSync(`/proc/${pid}/cmdline`, 'utf8').replaceAll('\0', ' ').trim();
  } catch {
    cmdline = '';
  }
  return { startId: `linux:${startTicks}`, cmdline };
}

function readPsProcessInfo(pid: number): { startId: string; cmdline: string } | undefined {
  try {
    const startId = execFileSync('ps', ['-o', 'lstart=', '-p', String(pid)], { encoding: 'utf8' }).trim();
    const cmdline = execFileSync('ps', ['-o', 'command=', '-p', String(pid)], { encoding: 'utf8' }).trim();
    if (!startId) return undefined;
    return { startId: `ps:${startId}`, cmdline };
  } catch {
    return undefined;
  }
}

export function readLiveProcessInfo(pid: number): { startId: string; cmdline: string } | undefined {
  if (!Number.isInteger(pid) || pid <= 0) return undefined;
  if (process.platform === 'linux') {
    return readLinuxProcessInfo(pid);
  }
  return readPsProcessInfo(pid);
}

export function captureProcessIdentity(pid: number | undefined, commandHint: string): ProcessIdentity | undefined {
  if (!pid || pid <= 0) return undefined;
  const info = readLiveProcessInfo(pid);
  if (!info) return undefined;
  return {
    pid,
    startId: info.startId,
    commandHint,
  };
}

export function isAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
  } catch {
    return false;
  }
  if (process.platform === 'linux') {
    return readLinuxProcessInfo(pid) !== undefined;
  }
  return true;
}

export function verifyProcessOwnership(identity: ProcessIdentity): { owned: boolean; reason: string } {
  const live = readLiveProcessInfo(identity.pid);
  if (!live) {
    return { owned: false, reason: 'already exited' };
  }
  if (live.startId !== identity.startId) {
    return { owned: false, reason: `pid ${identity.pid} startId mismatch (reused pid)` };
  }
  if (identity.commandHint && live.cmdline && !live.cmdline.includes(identity.commandHint)) {
    return { owned: false, reason: `pid ${identity.pid} command mismatch` };
  }
  return { owned: true, reason: 'verified' };
}

export function writeRunDirOwnerMarker(runDir: string, runId: string, instanceId: string): void {
  writeFileSync(
    join(runDir, RUN_DIR_OWNER_MARKER),
    JSON.stringify({ owner: 'verify-rustx', runId, instanceId }, null, 2) + '\n',
    { flag: 'wx', mode: 0o600 },
  );
}

export function isOwnedScratchRunDir(runDir: string, runId: string, instanceId?: string): boolean {
  const absRunDir = resolve(runDir);
  const absTmp = resolve(tmpdir());
  const inTmp = absRunDir.startsWith(`${absTmp}/`);
  if (!inTmp || !basename(absRunDir).startsWith('verify-rustx-')) {
    return false;
  }
  const markerPath = join(absRunDir, RUN_DIR_OWNER_MARKER);
  if (!existsSync(markerPath)) {
    return false;
  }
  try {
    const marker = JSON.parse(readFileSync(markerPath, 'utf8')) as {
      owner?: string;
      runId?: string;
      instanceId?: string;
    };
    if (marker.owner !== 'verify-rustx' || marker.runId !== runId) {
      return false;
    }
    if (instanceId && marker.instanceId !== instanceId) {
      return false;
    }
    return true;
  } catch {
    return false;
  }
}

export function isOwnedStateFile(stateFile: string, runId: string, instanceId?: string): boolean {
  if (!existsSync(stateFile)) return false;
  try {
    const parsed = JSON.parse(readFileSync(stateFile, 'utf8')) as { runId?: string; instanceId?: string };
    if (parsed.runId !== runId) return false;
    if (instanceId && parsed.instanceId !== instanceId) return false;
    return true;
  } catch {
    return false;
  }
}

async function stopOwnedProcessGroup(
  identity: ProcessIdentity | undefined,
  label: string,
  timeoutMs = 15_000,
): Promise<string> {
  if (!identity || !identity.pid || identity.pid <= 0) {
    return `${label}: skipped (no pid)`;
  }
  if (!isAlive(identity.pid)) {
    return `${label}: already exited (pid ${identity.pid})`;
  }
  const ownership = verifyProcessOwnership(identity);
  if (!ownership.owned) {
    return `${label}: skipped (${ownership.reason})`;
  }
  try {
    process.kill(-identity.pid, 'SIGTERM');
  } catch {
    try { process.kill(identity.pid, 'SIGTERM'); } catch {}
  }
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (!isAlive(identity.pid) || !verifyProcessOwnership(identity).owned) {
      return `${label}: exited cleanly after SIGTERM (pid ${identity.pid})`;
    }
    await new Promise(r => setTimeout(r, 150));
  }
  if (verifyProcessOwnership(identity).owned) {
    try {
      process.kill(-identity.pid, 'SIGKILL');
    } catch {
      try { process.kill(identity.pid, 'SIGKILL'); } catch {}
    }
    return `${label}: forced SIGKILL after ${timeoutMs}ms (pid ${identity.pid})`;
  }
  return `${label}: exited cleanly after SIGTERM (pid ${identity.pid})`;
}

export async function teardownRun(
  record: TeardownRecord,
  options: { keepRunDir?: boolean; removeStateFile?: boolean } = {},
): Promise<TeardownResult> {
  const { keepRunDir = false, removeStateFile = true } = options;
  const webResult = await stopOwnedProcessGroup(record.webProcess, 'web-preview', 10_000);
  const dogfoodResult = await stopOwnedProcessGroup(record.dogfoodProcess, 'dogfood-server', 35_000);

  let removedRunDir = false;
  if (!keepRunDir && record.runDir && existsSync(record.runDir)) {
    if (isOwnedScratchRunDir(record.runDir, record.runId, record.instanceId)) {
      rmSync(record.runDir, { recursive: true, force: true });
      removedRunDir = true;
    }
  }

  let removedStateFile = false;
  if (removeStateFile && record.stateFile && isOwnedStateFile(record.stateFile, record.runId, record.instanceId)) {
    unlinkSync(record.stateFile);
    removedStateFile = true;
  }

  return {
    ok: true,
    runId: record.runId,
    stopped: [webResult, dogfoodResult],
    removedRunDir,
    removedStateFile,
    evidencePreserved: 'artifacts/verify-rustx/ is never touched by cleanup.ts',
  };
}
