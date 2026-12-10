import { createHash } from 'node:crypto';
import { mkdirSync } from 'node:fs';
import { homedir } from 'node:os';
import { isAbsolute, join } from 'node:path';

/** Durable product metadata, separate from native runtime and secret scratch.
 * Opaque launch arguments distinguish profiles without resolving Native config. */
export function workspacePreferencesFile(workspaces: readonly string[], forwarded: readonly string[], stateDirectory?: string) {
  const profile = createHash('sha256').update(JSON.stringify({ workspaces: [...workspaces].sort(), forwarded })).digest('hex');
  const stateHome = process.env.XDG_STATE_HOME;
  const base = stateDirectory ?? join(stateHome && isAbsolute(stateHome) ? stateHome : join(homedir(), '.local', 'state'), 'rustx', 'web');
  const directory = join(base, profile);
  mkdirSync(directory, { recursive: true, mode: 0o700 });
  return join(directory, 'workspaces.json');
}
