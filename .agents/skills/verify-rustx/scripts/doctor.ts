#!/usr/bin/env -S node --experimental-transform-types
import { readFileSync, existsSync, statSync } from 'node:fs';
import { resolve } from 'node:path';
import { execFileSync } from 'node:child_process';

const repoRoot = resolve(import.meta.dirname, '../../../..');

function parseStatePath(argv: string[]): string {
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--state' && argv[i + 1]) return resolve(argv[i + 1]);
  }
  throw new Error('Usage: doctor.ts --state <path/to/state.json>');
}

function pidAlive(pid: number | undefined): boolean {
  if (!pid || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

const statePath = parseStatePath(process.argv.slice(2));
const checks: { name: string; ok: boolean; detail: string }[] = [];

if (!existsSync(statePath)) {
  console.error(JSON.stringify({ ok: false, error: `State file not found: ${statePath}` }, null, 2));
  process.exit(1);
}

const state = JSON.parse(readFileSync(statePath, 'utf8'));
const currentHead = execFileSync('git', ['-C', repoRoot, 'rev-parse', 'HEAD'], { encoding: 'utf8' }).trim();
const binaryExists = existsSync(state.rustxBinary);
const binaryMtime = binaryExists ? statSync(state.rustxBinary).mtime.toISOString() : 'missing';

checks.push({
  name: 'dogfood-process',
  ok: pidAlive(state.dogfoodPid),
  detail: `pid=${state.dogfoodPid}`,
});
checks.push({
  name: 'web-process',
  ok: pidAlive(state.webPid),
  detail: `pid=${state.webPid} port=${state.webPort}`,
});
checks.push({
  name: 'build-identity',
  ok: binaryExists && state.gitHead === currentHead && binaryMtime === state.rustxBinaryMtime,
  detail: `head=${state.gitHead.slice(0, 12)} current=${currentHead.slice(0, 12)} binaryMtime=${binaryMtime}`,
});

try {
  const res = await fetch(state.webUrl);
  const body = await res.text();
  checks.push({
    name: 'web-reachable',
    ok: res.ok && body.includes('<title>rustX</title>'),
    detail: `status=${res.status} url=${state.webUrl}`,
  });
} catch (err) {
  checks.push({ name: 'web-reachable', ok: false, detail: String(err) });
}

try {
  const res = await fetch(`${state.webUrl}/product-host/list`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: '{}',
  });
  const catalog = await res.json() as { authorityId?: string; workspaces?: { displayName: string }[] };
  const names = (catalog.workspaces ?? []).map(w => w.displayName);
  checks.push({
    name: 'workspaces-available',
    ok: res.ok && names.length >= 2,
    detail: `authority=${catalog.authorityId ?? 'none'} workspaces=${names.join(', ')}`,
  });
} catch (err) {
  checks.push({ name: 'workspaces-available', ok: false, detail: String(err) });
}

try {
  const { AppServerHost } = await import(resolve(repoRoot, 'tui/src/app-server/host.ts'));
  const token = readFileSync(state.tokenFile, 'utf8').trim();
  const remote = await AppServerHost.connectRemote({ endpoint: state.endpoint, token });
  try {
    const listed = await remote.listSessions();
    checks.push({
      name: 'app-server-connected',
      ok: Array.isArray(listed.sessions),
      detail: `endpoint=${state.endpoint} sessions=${listed.sessions.length}`,
    });
  } finally {
    await remote.shutdown();
  }
} catch (err) {
  checks.push({ name: 'app-server-connected', ok: false, detail: String(err) });
}

const ok = checks.every(c => c.ok);
console.log(JSON.stringify({ ok, runId: state.runId, scenario: state.scenario, checks }, null, 2));
process.exit(ok ? 0 : 1);
