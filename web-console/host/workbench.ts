/** Host-owned workspace browsing and PTYs. Never imported into the browser. */
import { constants, openSync, closeSync, fstatSync, existsSync } from 'node:fs';
import { randomUUID } from 'node:crypto';
import { createRequire } from 'node:module';
import { terminalProcess, type TerminalProcess } from './terminal-process.ts';
import type { ClientWorkspace } from './workspace-picker.ts';
import { WorkspaceHostError } from '../shared/workspaces/host.ts';
import type { WorkbenchRequest, WorkbenchResult, WorkbenchTarget } from '../shared/workspaces/workbench.ts';
export const workspaceDescriptors = createRequire(import.meta.url)('./workspace-fs/build/Release/workspace_fs.node') as {
  openChild(fd: number, name: string, directory: boolean): number;
  openDirectory(fd: number): object;
  closeDirectory(stream: object): void;
  entries(stream: object): { entries: { name: Buffer; directory: boolean; link: boolean }[]; more: boolean };
};
const MAX_OUTPUT = 256 * 1024;
type TerminalOwner = WorkbenchTarget & { generation?: bigint };
type TerminalRead = () => Promise<{ cwd: string; ownershipGeneration?: string }>;
type TerminalRequest = Exclude<WorkbenchRequest, { kind: 'applications' | 'open' | 'office' | 'preview' | 'resolve' | 'files' }>;
function sameTarget(a: WorkbenchTarget, b: WorkbenchTarget) {
  return 'workspace_id' in a ? 'workspace_id' in b && a.workspace_id === b.workspace_id
    : 'session_id' in b && a.session_id === b.session_id && a.active_node === b.active_node;
}
function sameOwner(a: TerminalOwner, b: TerminalOwner) { return sameTarget(a, b) && a.generation === b.generation; }
interface TerminalState { owner: TerminalOwner; shell: string; pty: TerminalProcess; stopping?: Promise<void>; failure?: string; output: string; offset: number; exited: boolean; listeners: Set<() => void>; done: Promise<void> }
/** Descriptor-relative traversal rejects symlinks at every component, including
 * ancestors of the authorized root. POSIX openat/fdopendir work on Linux and macOS. */
export type WorkspaceRoot = string | { cwd: string; identity: ClientWorkspace['identity'] };
export function openWorkspacePath(root: WorkspaceRoot, path: string, directory: boolean): number {
  if (typeof path !== 'string' || path.length > 4096 || path.startsWith('/') || path.split('/').some(p => p === '..' || p === '.' || p.includes('\0'))) throw new Error('Invalid workspace path');
  let fd = openSync('/', constants.O_RDONLY | constants.O_DIRECTORY);
  try {
    const cwd = typeof root === 'string' ? root : root.cwd;
    const descend = (part: string, directory: boolean) => {
      const next = workspaceDescriptors.openChild(fd, part, directory);
      closeSync(fd); fd = next;
    };
    for (const part of cwd.split('/').filter(Boolean)) descend(part, true);
    if (typeof root !== 'string') {
      const { dev, ino } = fstatSync(fd, { bigint: true });
      if (String(dev) !== root.identity.device || String(ino) !== root.identity.inode) {
        throw new WorkspaceHostError('Workspace directory was replaced', 'authorization_revoked');
      }
    }
    const parts = path.split('/').filter(Boolean);
    parts.forEach((part, index) => descend(part, index < parts.length - 1 || directory));
    return fd;
  } catch (error) { closeSync(fd); throw error; }
}
export function withWorkspacePath<T>(cwd: WorkspaceRoot, path: string, directory: boolean, action: (fd: number) => T): T {
  const fd = openWorkspacePath(cwd, path, directory);
  try { return action(fd); } finally { closeSync(fd); }
}
type DirectoryRoot = Exclude<WorkspaceRoot, string> & { workspaceId: string; ownershipGeneration?: string };
interface DirectoryCursor {
  stream: object;
  target: WorkbenchTarget;
  workspaceId: string;
  generation?: string;
  path: string;
  revision: string;
  expiry: NodeJS.Timeout;
}
function directoryRevision(fd: number) {
  const { dev, ino, mtimeNs, ctimeNs } = fstatSync(fd, { bigint: true });
  return [dev, ino, mtimeNs, ctimeNs].join(':');
}
function staleDirectory() {
  return new WorkspaceHostError('Directory changed or listing expired', 'source_changed');
}

/** A continuation identifies one position, never authority. Reopen the entire
 * authorized path on every page and verify it again before publication. */
export class WorkspaceDirectories {
  private readonly cursors = new Map<string, DirectoryCursor>();
  private discard(token: string) {
    const cursor = this.cursors.get(token);
    if (!cursor) return;
    this.cursors.delete(token);
    clearTimeout(cursor.expiry);
    workspaceDescriptors.closeDirectory(cursor.stream);
  }
  close(workspaceId?: string) {
    for (const [token, cursor] of this.cursors) {
      if (workspaceId === undefined || cursor.workspaceId === workspaceId) this.discard(token);
    }
  }
  page(root: DirectoryRoot, target: WorkbenchTarget, { path, continuation }: Extract<WorkbenchRequest, { kind: 'files' }>): WorkbenchResult {
    const cursor = continuation === undefined ? undefined : this.cursors.get(continuation);
    if (continuation !== undefined) {
      if (!cursor || !sameTarget(target, cursor.target) || cursor.path !== path || root.workspaceId !== cursor.workspaceId
        || root.ownershipGeneration !== cursor.generation) throw staleDirectory();
      this.cursors.delete(continuation);
      clearTimeout(cursor.expiry);
    }
    let stream = cursor?.stream;
    try {
      const revision = withWorkspacePath(root, path, true, fd => {
        const current = directoryRevision(fd);
        if (cursor && cursor.revision !== current) throw staleDirectory();
        stream ??= workspaceDescriptors.openDirectory(fd);
        return current;
      });
      const page = workspaceDescriptors.entries(stream!);
      if (withWorkspacePath(root, path, true, directoryRevision) !== revision) throw staleDirectory();
      const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
      const entries = page.entries.map(entry => ({ ...entry, name: decoder.decode(entry.name) }));
      if (!page.more) return { cwd: root.cwd, entries };
      // Evict idle listings, never grow a directory-sized snapshot or cursor history.
      if (this.cursors.size >= 32) this.discard(this.cursors.keys().next().value!);
      const nextDirectoryPage = randomUUID();
      const expiry = setTimeout(() => this.discard(nextDirectoryPage), 5 * 60_000).unref();
      this.cursors.set(nextDirectoryPage, { stream: stream!, workspaceId: root.workspaceId, generation: root.ownershipGeneration,
        target: { ...target }, path, revision, expiry });
      stream = undefined;
      return { cwd: root.cwd, entries, nextDirectoryPage };
    } finally { if (stream) workspaceDescriptors.closeDirectory(stream); }
  }
}

export class WorkspaceTerminals {
  private terminals = new Map<string, TerminalState>();
  private closed = false;
  private closing?: Promise<void>;
  private readonly removed = new Map<string, TerminalOwner>();
  // Register before native reads. Retirements cover both retained processes and
  // reads that have not returned their generation yet; no unbounded tombstone map.
  private readonly admissions = new Set<{ target: WorkbenchTarget; retiredThrough: bigint; retired: boolean }>();
  private readonly supervisor?: string;
  private readonly spawnTerminal: typeof terminalProcess;
  constructor(supervisor?: string, spawnTerminal = terminalProcess) { this.supervisor = supervisor; this.spawnTerminal = spawnTerminal; }
  readonly shells = ['/bin/bash', '/bin/zsh', '/bin/sh'].filter(existsSync);
  close(): Promise<void> {
    this.closed = true;
    return this.closing ??= this.settle([...this.terminals]);
  }
  async retireOwnership(session: string, retiredThrough: string) {
    const watermark = BigInt(retiredThrough);
    for (const admission of this.admissions) if ('session_id' in admission.target && admission.target.session_id === session && admission.retiredThrough < watermark) admission.retiredThrough = watermark;
    return this.settle([...this.terminals].filter(([, { owner }]) => 'session_id' in owner && owner.session_id === session && owner.generation! <= watermark));
  }
  async retireWorkspace(workspace: string) {
    const target = { workspace_id: workspace };
    for (const admission of this.admissions) if (sameTarget(admission.target, target)) admission.retired = true;
    return this.settle([...this.terminals].filter(([, { owner }]) => sameTarget(owner, target)));
  }
  async retireNative() {
    for (const admission of this.admissions) if ('session_id' in admission.target) admission.retired = true;
    return this.settle([...this.terminals].filter(([, { owner }]) => 'session_id' in owner));
  }
  private async settle(terminals: [string, TerminalState][]) {
    const results = await Promise.allSettled(terminals.map(([id, terminal]) => this.stop(id, terminal)));
    const failures = results.flatMap(result => result.status === 'rejected' ? [result.reason] : []);
    if (failures.length) throw new AggregateError(failures, 'Terminal settlement failed');
  }
  private stop(id: string, terminal: TerminalState): Promise<void> {
    return terminal.stopping ??= (async () => {
      await terminal.pty.stop();
      this.terminals.delete(id);
      this.removed.set(id, terminal.owner);
      while (this.removed.size > 128) this.removed.delete(this.removed.keys().next().value!);
    })();
  }
  async request(target: WorkbenchTarget, read: TerminalRead, request: TerminalRequest, signal?: AbortSignal): Promise<WorkbenchResult> {
    if (this.closed) throw new Error('Terminal Host is closed');
    // Close cannot admit execution and remains valid after native deletion.
    if (request.kind === 'close') {
      const terminal = this.terminals.get(request.id);
      const owner = terminal?.owner ?? this.removed.get(request.id);
      if (!owner || !sameTarget(owner, target)) throw new Error('Terminal does not belong to this target');
      if (terminal) await this.stop(request.id, terminal);
      return this.list(owner);
    }
    const admission = { target, retiredThrough: 0n, retired: false };
    this.admissions.add(admission);
    try {
      const native = await read();
      const owner: TerminalOwner = 'session_id' in target ? { ...target, generation: BigInt(native.ownershipGeneration!) } : target;
      const check = () => {
        signal?.throwIfAborted();
        if (this.closed) throw new Error('Terminal Host is closed');
        if (admission.retired || owner.generation !== undefined && owner.generation <= admission.retiredThrough) throw new Error('Terminal owner retired during admission');
      };
      check();
      return await this.execute(owner, native.cwd, request, check, signal);
    } finally { this.admissions.delete(admission); }
  }
  private list(owner: TerminalOwner): WorkbenchResult {
    return { terminals: [...this.terminals].filter(([, t]) => sameOwner(t.owner, owner)).map(([id, t]) => ({ id, shell: t.shell, exited: t.exited })), shells: this.shells };
  }
  private async execute(owner: TerminalOwner, cwd: string, request: Exclude<TerminalRequest, { kind: 'close' }>, check: () => void, signal?: AbortSignal): Promise<WorkbenchResult> {
    const list = () => this.list(owner);
    if (request.kind === 'terminals') return list();
    if (typeof request.id !== 'string' || !/^[a-f0-9-]{36}$/.test(request.id)) throw new Error('Invalid terminal identity');
    if (request.kind === 'create') {
      if (!this.supervisor) throw new Error('Native terminal supervisor unavailable');
      if (this.removed.has(request.id)) throw new Error('Terminal identity has settled');
      if (!this.shells.includes(request.shell)) throw new Error('Unsupported shell');
      // Retain at most eight output buffers, evicting only proven settled units.
      if (!this.terminals.has(request.id) && this.terminals.size >= 8) { for (const [id, terminal] of this.terminals) if (terminal.exited) { await this.stop(id, terminal); break; } }
      check();
      const previous = this.terminals.get(request.id);
      if (previous) { if (!sameOwner(previous.owner, owner) || previous.shell !== request.shell || previous.stopping || previous.failure) throw new Error('Terminal identity conflict'); await previous.pty.ready; check(); if (this.closed || previous.stopping) throw new Error('Terminal owner retired during creation'); return list(); }
      if (this.removed.has(request.id)) throw new Error('Terminal identity has settled');
      if (this.terminals.size >= 8) throw new Error('Close a terminal before opening another (maximum 8)');
      const pty = this.spawnTerminal(this.supervisor, request.shell, cwd, data => {
        t.output += data; if (t.output.length > MAX_OUTPUT) { const removed = t.output.length - MAX_OUTPUT; t.output = t.output.slice(removed); t.offset += removed; }
        t.listeners.forEach(fn => fn());
      });
      const t: TerminalState = { owner, pty, shell: request.shell, output: '', offset: 0, exited: false, listeners: new Set(), done: pty.done };
      this.terminals.set(request.id, t);
      void pty.done.then(() => { t.exited = true; t.listeners.forEach(fn => fn()); }, error => { t.failure = String(error); t.listeners.forEach(fn => fn()); });
      try { await pty.ready; check(); if (this.closed || t.stopping) throw new Error('Terminal owner retired during creation'); }
      catch (error) { await this.stop(request.id, t); throw error; }
      return list();
    }
    const terminal = this.terminals.get(request.id);
    if (!terminal || !sameOwner(terminal.owner, owner)) throw new Error('Terminal does not belong to this target');
    if (terminal.failure) throw new Error(terminal.failure);
    if (terminal.stopping) throw new Error('Terminal is closing');
    if (request.kind === 'input') { if (typeof request.data !== 'string' || request.data.length > 16384 || terminal.exited) throw new Error('Terminal input unavailable'); terminal.pty.write(request.data); return {}; }
    if (request.kind === 'resize') { if (![request.cols, request.rows].every(n => Number.isInteger(n) && n >= 1 && n <= 500)) throw new Error('Invalid terminal size'); if (!terminal.exited) terminal.pty.resize(request.cols, request.rows); return {}; }
    if (request.kind !== 'poll' || !Number.isSafeInteger(request.cursor) || request.cursor < 0 || request.cursor > terminal.offset + terminal.output.length) throw new Error('Invalid terminal cursor');
    if (request.cursor === terminal.offset + terminal.output.length && !terminal.exited && !terminal.failure) await new Promise<void>(resolve => {
      const done = () => { clearTimeout(timeout); terminal.listeners.delete(done); signal?.removeEventListener('abort', done); resolve(); };
      const timeout = setTimeout(done, 25000);
      terminal.listeners.add(done); signal?.addEventListener('abort', done, { once: true }); if (signal?.aborted) done();
    });
    // Poll publication is still owned by the admission retained across its wait.
    check();
    if (terminal.failure) throw new Error(terminal.failure);
    return { output: terminal.output.slice(Math.max(0, request.cursor - terminal.offset)), cursor: terminal.offset + terminal.output.length, reset: request.cursor < terminal.offset, exited: terminal.exited };
  }
}
