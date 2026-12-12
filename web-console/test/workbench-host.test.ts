// @vitest-environment node
import { afterEach, expect, it, onTestFailed, vi } from 'vitest';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync, symlinkSync, realpathSync, renameSync, openSync, closeSync, constants, readFileSync, writeSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { randomUUID } from 'node:crypto';
import { workspaceDescriptors, WorkspaceTerminals } from '../host/workbench';
import { FILE_PREVIEW_LIMITS, type FileReadOptions } from '../shared/file-preview.ts';
import { FixtureWorkspaceHost as LocalWorkspaceHost } from './fixture-workspace-host.ts';
const directories: string[] = [];
const services: WorkspaceTerminals[] = [];
afterEach(async () => { vi.unstubAllEnvs(); await Promise.all(services.splice(0).map(service => service.close())); directories.splice(0).forEach(path => rmSync(path, { recursive: true, force: true })); });
function directory() { const path = realpathSync(mkdtempSync(join(tmpdir(), 'rustx-workbench-'))); directories.push(path); return path; }
it('admits registered workspace files before a native Session exists and rejects unregistered or mixed targets', async () => {
  const root = directory(), other = directory();
  writeFileSync(join(root, 'hello.txt'), 'Before first submission');
  const native = vi.fn(async () => { throw new Error('No native Session exists'); });
  const host = new LocalWorkspaceHost({ nativeFilesystem: 'shared', registrations: [{ id: 'root', cwd: root, displayName: 'Root' }, { id: 'other', cwd: other, displayName: 'Other' }], metadataFile: join(root, 'metadata.json'), endpoint: 'ws://localhost:8080' }, undefined, native);
  try {
    const scope = await host.listWorkspaces(), target = { workspace_id: scope.workspaces[0]!.id };
    const read = { kind: 'text' as const, offset: 1, limit: 1 };
    const result = await host.workbench(scope, { target, request: { kind: 'preview', path: 'hello.txt', read } });
    expect(result.cwd).toBe(root);
    expect(new TextDecoder().decode(result.preview!.data)).toBe('Before first submission');
    for (const kind of ['read', 'bytes', 'unknown']) {
      await expect(host.workbench(scope, { target, request: { kind, path: 'hello.txt' } as never })).rejects.toThrow('Invalid workbench request');
    }
    for (const invalid of [{ workspace_id: 'unknown' }, { workspace_id: root }, { ...target, session_id: 'A', active_node: 'node-A' }])
      await expect(host.workbench(scope, { target: invalid, request: { kind: 'files', path: '' } })).rejects.toThrow();
    await expect(host.workbench({ ...scope, authorityId: 'retired' }, { target, request: { kind: 'files', path: '' } })).rejects.toThrow('replaced');
    await expect(host.workbench(scope, { target, request: { kind: 'preview', path: '../hello.txt', read } })).rejects.toThrow();
    await host.removeWorkspace(scope, target.workspace_id);
    await expect(host.workbench(scope, { target, request: { kind: 'files', path: '' } })).rejects.toThrow('Unknown Workspace registration');
    expect(native).not.toHaveBeenCalled();
    const pendingRead = expect(host.workbench(scope, { target: { workspace_id: scope.workspaces[1]!.id }, request: { kind: 'files', path: '' } })).rejects.toThrow('replaced');
    await host.close(); await pendingRead;
  } finally { await host.close(); }
});
it('workspace PTYs stay isolated, survive native connection loss, and settle when their registration is removed', async () => {
  const root = directory(), other = directory(), id = randomUUID();
  let lost!: () => void;
  const host = new LocalWorkspaceHost({ registrations: [{ id: 'root', cwd: root, displayName: 'Root' }, { id: 'other', cwd: other, displayName: 'Other' }], metadataFile: join(root, 'metadata.json'), endpoint: 'ws://localhost:8080', nativeFilesystem: 'shared', transportToken: 'test', terminalSupervisor: fileURLToPath(new URL('../../target/debug/interactive-supervisor', import.meta.url)) }, undefined, async () => ({ cwd: root, ownershipGeneration: '1' }), async (_e, _t, _r, onLost) => { lost = onLost; return async () => {}; });
  try {
    const scope = await host.listWorkspaces(), target = { workspace_id: scope.workspaces[0]!.id }, otherTarget = { workspace_id: scope.workspaces[1]!.id };
    await host.workbench(scope, { target, request: { kind: 'create', id, shell: '/bin/sh' } });
    expect((await host.workbench(scope, { target: otherTarget, request: { kind: 'terminals' } })).terminals).toEqual([]);
    for (const request of [{ kind: 'input' as const, id, data: 'exit\r' }, { kind: 'close' as const, id }])
      await expect(host.workbench(scope, { target: otherTarget, request })).rejects.toThrow('belong');
    const session = { session_id: 'A', active_node: 'node-A' };
    await host.workbench(scope, { target: session, request: { kind: 'terminals' } });
    lost();
    await expect(host.workbench(scope, { target: session, request: { kind: 'terminals' } })).rejects.toThrow('connection ended');
    await host.workbench(scope, { target, request: { kind: 'input', id, data: "printf 'WORKSPACE_PID_%s\\n' \"$$\"; pwd\r" } });
    let output = '', cursor = 0;
    while (!/WORKSPACE_PID_(\d+)/.test(output) || !output.includes(root)) {
      const result = await host.workbench(scope, { target, request: { kind: 'poll', id, cursor } });
      output += result.output; cursor = result.cursor!;
    }
    const pid = Number(/WORKSPACE_PID_(\d+)/.exec(output)![1]);
    await host.removeWorkspace(scope, target.workspace_id);
    expect(() => process.kill(pid, 0)).toThrow();
    await expect(host.workbench(scope, { target, request: { kind: 'input', id, data: 'echo leaked\r' } })).rejects.toThrow('Unknown Workspace registration');
    await host.workbench(scope, { target, request: { kind: 'close', id } });
  } finally { await expect(host.close()).rejects.toThrow('settlement failed'); }
});
it('workspace removal fences an already pending PTY admission', async () => {
  const spawn = vi.fn(), service = new WorkspaceTerminals('/unused', spawn), target = { workspace_id: randomUUID() };
  services.push(service);
  let release!: (value: { cwd: string }) => void;
  const pending = new Promise<{ cwd: string }>(resolve => { release = resolve; });
  const create = service.request(target, () => pending, { kind: 'create', id: randomUUID(), shell: '/bin/sh' });
  const failed = expect(create).rejects.toThrow('retired');
  await service.retireWorkspace(target.workspace_id);
  release({ cwd: directory() });
  await failed;
  expect(spawn).not.toHaveBeenCalled();
});
async function directoryHost(root: string, generation = () => '1') {
  const host = new LocalWorkspaceHost({ nativeFilesystem: 'shared', transportToken: 'test', registrations: [{ id: 'root', cwd: root, displayName: 'Root' }],
    metadataFile: join(directory(), 'metadata.json'), endpoint: 'ws://localhost:8080' }, undefined, async () => ({ cwd: root, ownershipGeneration: generation() }));
  const scope = await host.listWorkspaces();
  return { host, scope, target: { workspace_id: scope.workspaces[0]!.id } };
}
it('lists relative directories without following symlinks or traversal', async () => {
  const root = directory(), outside = directory();
  mkdirSync(join(root, 'nested')); symlinkSync(outside, join(root, 'escape'));
  const { host, scope, target } = await directoryHost(root);
  const list = (path: string) => host.workbench(scope, { target, request: { kind: 'files', path } });
  try {
    expect((await list('')).entries).toEqual(expect.arrayContaining([
      { name: 'nested', directory: true, link: false }, { name: 'escape', directory: false, link: true },
    ]));
    expect((await list('nested')).entries).toEqual([]);
    await expect(list('../secret')).rejects.toThrow();
    await expect(list('escape')).rejects.toThrow();
  } finally { await host.close(); }
});
it('a real PTY uses the requested cwd, resizes, reattaches output and rejects foreign ownership', async () => {
  vi.stubEnv('RUSTX_WORKBENCH_SENTINEL', 'private-host-value');
  const service = new WorkspaceTerminals(fileURLToPath(new URL('../../target/debug/interactive-supervisor', import.meta.url))); services.push(service); const root = directory(), id = randomUUID();
  const create = { kind: 'create' as const, id, shell: '/bin/sh' };
  expect((await service.request({session_id:'A',active_node:'node'}, async()=>({cwd:root,ownershipGeneration:'1'}), create)).terminals).toHaveLength(1);
  expect((await service.request({session_id:'A',active_node:'node'}, async()=>({cwd:root,ownershipGeneration:'1'}), create)).terminals).toHaveLength(1);
  await expect(service.request({session_id:'B',active_node:'node'}, async()=>({cwd:root,ownershipGeneration:'1'}), { kind: 'input', id, data: 'exit\r' })).rejects.toThrow('belong');
  await service.request({session_id:'A',active_node:'node'}, async()=>({cwd:root,ownershipGeneration:'1'}), { kind: 'resize', id, cols: 93, rows: 31 });
  await service.request({session_id:'A',active_node:'node'}, async()=>({cwd:root,ownershipGeneration:'1'}), { kind: 'input', id, data: "pwd; stty size; echo HOST_ENV_${RUSTX_WORKBENCH_SENTINEL-unset}; printf 'WORKBENCH_%s\\n' READY; exit\r" });
  let cursor = 0, output = '';
  for (;;) { const result = await service.request({session_id:'A',active_node:'node'}, async()=>({cwd:root,ownershipGeneration:'1'}), { kind: 'poll', id, cursor }); cursor = result.cursor!; output += result.output; if (result.exited) break; }
  expect(output).toContain('HOST_ENV_unset'); expect(output).not.toContain('private-host-value'); expect(output).toContain(root); expect(output).toContain('31 93'); expect(output).toContain('WORKBENCH_READY');
  expect((await service.request({session_id:'A',active_node:'node'}, async()=>({cwd:root,ownershipGeneration:'1'}), { kind: 'poll', id, cursor: 0 })).output).toBe(output);
  await service.request({session_id:'A',active_node:'node'}, async()=>({cwd:root,ownershipGeneration:'1'}), { kind: 'close', id }); expect((await service.request({session_id:'A',active_node:'node'}, async()=>({cwd:root,ownershipGeneration:'1'}), { kind: 'terminals' })).terminals).toEqual([]);
});
it('Host rereads the exact native target and rejects a replaced authority before browsing', async () => {
  const root = directory(); writeFileSync(join(root, 'a.txt'), 'A'); let calls = 0;
  const host = new LocalWorkspaceHost({ registrations: [{ id: 'root', cwd: root, displayName: 'Root' }], metadataFile: join(root, 'metadata.json'), nativeFilesystem: 'shared', transportToken: 'test', endpoint: 'ws://localhost:8080' }, undefined, async (_endpoint, _token, target) => { expect(target).toEqual({ session_id: 'A', active_node: 'node-A' }); calls++; return { cwd: root, ownershipGeneration: '1' }; });
  try {
    const scope = await host.listWorkspaces(); const call = { target: { session_id: 'A', active_node: 'node-A' }, request: { kind: 'preview' as const, path: 'a.txt', read: { kind: 'text' as const, offset: 1, limit: 1 } } };
    expect((await host.workbench(scope, call)).preview?.data).toEqual(new TextEncoder().encode('A'));
    expect(calls).toBe(2);
    await expect(host.workbench({ ...scope, authorityId: 'retired' }, call)).rejects.toThrow(); expect(calls).toBe(2);
  } finally { await host.close(); }
});

it('held directory descriptors survive path replacement without following its replacement symlink', () => {
  const root = directory(), outside = directory();
  mkdirSync(join(root, 'nested')); writeFileSync(join(root, 'nested/a.txt'), 'inside'); writeFileSync(join(outside, 'a.txt'), 'outside');
  const parent = openSync(root, constants.O_RDONLY | constants.O_DIRECTORY);
  const held = workspaceDescriptors.openChild(parent, 'nested', true);
  try {
    renameSync(join(root, 'nested'), join(root, 'retained')); symlinkSync(outside, join(root, 'nested'));
    expect(() => workspaceDescriptors.openChild(parent, 'nested', true)).toThrow();
    const stream = workspaceDescriptors.openDirectory(held);
    try { expect(workspaceDescriptors.entries(stream).entries.map(entry => entry.name.toString())).toEqual(['a.txt']); }
    finally { workspaceDescriptors.closeDirectory(stream); }
    expect(() => workspaceDescriptors.entries(stream)).toThrow('Closed directory stream');
    const file = workspaceDescriptors.openChild(held, 'a.txt', false);
    try { expect(readFileSync(file, 'utf8')).toBe('inside'); } finally { closeSync(file); }
    for (const name of ['', '..', '.', 'a/b', 'a\0b']) expect(() => workspaceDescriptors.openChild(held, name, false)).toThrow();
  } finally { closeSync(held); closeSync(parent); }
});
it('resumes bounded native pages past 2000 entries with exact filename identity and no duplicates', async () => {
  const root = directory(), name = '\ufeff文件.txt';
  mkdirSync(join(root, 'large'));
  const names = [name, ...Array.from({ length: 2047 }, (_, i) => String(i))];
  for (const file of names) writeFileSync(join(root, 'large', file), '');
  const { host, scope, target } = await directoryHost(root);
  try {
    const seen: string[] = [];
    let continuation: string | undefined;
    do {
      const page = await host.workbench(scope, { target, request: { kind: 'files', path: 'large', continuation } });
      expect(page.entries).toHaveLength(128);
      seen.push(...page.entries!.map(row => row.name));
      expect(seen.length).toBeLessThanOrEqual(names.length);
      continuation = page.nextDirectoryPage;
    } while (continuation);
    expect(seen.sort()).toEqual(names.sort());
  } finally { await host.close(); }
});

it('binds each continuation to its authorized target, path, generation and unchanged directory', async () => {
  const root = directory(), path = 'many';
  mkdirSync(join(root, path));
  for (let i = 0; i < 129; i++) writeFileSync(join(root, path, String(i)), '');
  let generation = '1';
  const { host, scope, target } = await directoryHost(root, () => generation);
  const session = { session_id: 'a', active_node: 'node' };
  const first = async () => (await host.workbench(scope, { target: session, request: { kind: 'files', path } })).nextDirectoryPage!;
  try {
    const continuation = await first();
    const request = { kind: 'files' as const, path, continuation };
    await expect(host.workbench(scope, { target, request })).rejects.toMatchObject({ kind: 'source_changed' });
    await expect(host.workbench(scope, { target: session, request: { ...request, path: '' } })).rejects.toMatchObject({ kind: 'source_changed' });
    generation = '2';
    await expect(host.workbench(scope, { target: session, request })).rejects.toMatchObject({ kind: 'source_changed' });
    const next = { ...request, continuation: await first() };
    const last = await host.workbench(scope, { target: session, request: next });
    expect(last.entries).toHaveLength(1);
    expect(last.nextDirectoryPage).toBeUndefined();
    await expect(host.workbench(scope, { target: session, request: next })).rejects.toMatchObject({ kind: 'source_changed' });
    const stale = { ...request, continuation: await first() };
    writeFileSync(join(root, path, 'changed'), '');
    await expect(host.workbench(scope, { target: session, request: stale })).rejects.toMatchObject({ kind: 'source_changed' });
    const replaced = { ...request, continuation: await first() };
    renameSync(join(root, path), join(root, 'old')); symlinkSync(directory(), join(root, path));
    await expect(host.workbench(scope, { target: session, request: replaced })).rejects.toThrow();
    const moved = { ...request, path: 'old', continuation: undefined };
    const token = (await host.workbench(scope, { target, request: moved })).nextDirectoryPage;
    await host.removeWorkspace(scope, target.workspace_id);
    await expect(host.workbench(scope, { target, request: { ...moved, continuation: token } })).rejects.toThrow('Unknown Workspace registration');
  } finally { await host.close(); }
});

it('evicts idle directory streams and expires abandoned positions without blocking new listings', async () => {
  const root = directory();
  for (let i = 0; i < 129; i++) writeFileSync(join(root, String(i)), '');
  const { host, scope, target } = await directoryHost(root);
  const page = (continuation?: string) => host.workbench(scope, { target, request: { kind: 'files', path: '', continuation } });
  vi.useFakeTimers();
  try {
    const first = (await page()).nextDirectoryPage;
    let last: string | undefined;
    for (let i = 0; i < 32; i++) last = (await page()).nextDirectoryPage;
    await expect(page(first)).rejects.toMatchObject({ kind: 'source_changed' });
    expect((await page(last)).entries).toHaveLength(1);
    const abandoned = (await page()).nextDirectoryPage;
    vi.advanceTimersByTime(5 * 60_000);
    await expect(page(abandoned)).rejects.toMatchObject({ kind: 'source_changed' });
    expect((await page()).entries).toHaveLength(128);
  } finally { await host.close(); vi.useRealTimers(); }
});

it.each(['linux', 'darwin'] as const)('opens an admitted file on %s with literal argv and the Session directory as cwd', async platform => {
  const { DesktopAdapter } = await import('../host/desktop');
  const root = directory(), outside = directory(), name = '-汉字 "quote";$(echo x).py';
  writeFileSync(join(root, name), 'print(1)'); symlinkSync(outside, join(root, 'escape'));
  const launch = vi.fn(async () => ({ status: 'spawned' as const }));
  const adapter = new DesktopAdapter({ platform, env: { PATH: '/bin', DISPLAY: ':0' }, macOSDesktop: () => true, executable: path => path, launch });
  const host = new LocalWorkspaceHost({ registrations: [{ id: 'root', cwd: root, displayName: 'Root' }], metadataFile: join(root, 'metadata.json'), nativeFilesystem: 'shared', transportToken: 'test', endpoint: 'ws://localhost:8080' }, adapter, async (_e, _t, target) => { if (target.active_node !== 'node-A') throw new Error('Retired node'); return { cwd: root, ownershipGeneration: '1' }; });
  try {
    const scope = await host.listWorkspaces(), target = { session_id: 'A', active_node: 'node-A' };
    await host.workbench(scope, { target, request: { kind: 'open', path: name, directory: false, application: 'code' } });
    expect(launch).toHaveBeenCalledWith(expect.objectContaining({ cwd: root, args: ['--new-window', '--', join(root, name)] }));
    await host.workbench(scope, { target, request: { kind: 'open', path: name, directory: false, application: 'files' } });
    expect(launch).toHaveBeenLastCalledWith(expect.objectContaining({ cwd: root, args: platform === 'darwin' ? ['-R', '--', join(root, name)] : [root] }));
    launch.mockClear();
    for (const path of ['../outside', '/etc/passwd', 'escape/file', 'missing']) await expect(host.workbench(scope, { target, request: { kind: 'open', path, directory: false, application: 'code' } })).rejects.toThrow();
    await expect(host.workbench(scope, { target: { ...target, active_node: 'retired' }, request: { kind: 'open', path: name, directory: false, application: 'code' } })).rejects.toThrow('Retired');
    await expect(host.workbench({ ...scope, authorityId: 'retired' }, { target, request: { kind: 'open', path: name, directory: false, application: 'files' } })).rejects.toThrow();
    expect(launch).not.toHaveBeenCalled();
  } finally { await host.close(); }
});
it('reads bounded text and binary ranges past the old whole-file limits through the admitted preview path', async () => {
  const root = directory(), outside = directory(), name = '\ufeff文件.txt';
  writeFileSync(join(root, name), 'x'.repeat(1024 * 1024) + '\n尾行\nmore');
  const offset = FILE_PREVIEW_LIMITS.fileBytes + 1;
  const fd = openSync(join(root, 'image.png'), 'w');
  try { writeSync(fd, Buffer.from([0, 255, 1, 2]), 0, 4, offset); } finally { closeSync(fd); }
  writeFileSync(join(outside, 'private'), 'outside'); symlinkSync(outside, join(root, 'escape'));
  const host = new LocalWorkspaceHost({ nativeFilesystem: 'shared', registrations: [{ id: 'root', cwd: root, displayName: 'Root' }], metadataFile: join(root, 'metadata.json'), endpoint: 'ws://localhost:8080' });
  try {
    const scope = await host.listWorkspaces(), target = { workspace_id: scope.workspaces[0]!.id };
    const preview = async (path: string, read: FileReadOptions) =>
      (await host.workbench(scope, { target, request: { kind: 'preview', path, read } })).preview!;
    const page = await preview(name, { kind: 'text', offset: 2, limit: 1 });
    expect(page).toMatchObject({ offset: 2, lines: 1, eof: false });
    expect(new TextDecoder().decode(page.data)).toBe('尾行');
    const read = { kind: 'bytes' as const, range: { offset, length: 2 } };
    const part = await preview('image.png', read);
    expect(part).toMatchObject({ offset, bytes: offset + 4, eof: false, data: Uint8Array.of(0, 255) });
    expect(await preview('image.png', { kind: 'bytes', range: { offset: offset + 2, length: 8 } }))
      .toMatchObject({ version: part.version, eof: true, data: Uint8Array.of(1, 2) });
    await expect(preview('image.png', { kind: 'bytes', range: { offset, length: FILE_PREVIEW_LIMITS.pageBytes + 1 } })).rejects.toThrow('Invalid byte range');
    await expect(preview('image.png', { kind: 'bytes' })).rejects.toThrow('too_large');
    for (const path of ['escape/private', '../private', '']) await expect(preview(path, read)).rejects.toThrow();
    writeFileSync(join(root, 'binary'), Buffer.from([0]));
    await expect(preview('binary', { kind: 'text', offset: 1, limit: 1 })).rejects.toThrow('malformed');
  } finally { await host.close(); }
});

it('resolves file references within the admitted native workspace without following symlinks', async () => {
  const root = directory(), outside = directory();
  mkdirSync(join(root, 'docs')); writeFileSync(join(root, 'docs/モルガン 解説.md'), '# document');
  writeFileSync(join(outside, 'secret'), 'private'); symlinkSync(outside, join(root, 'escape'));
  const host = new LocalWorkspaceHost({ registrations: [{ id: 'root', cwd: root, displayName: 'Root' }], metadataFile: join(root, 'metadata.json'), nativeFilesystem: 'shared', transportToken: 'test', endpoint: 'ws://localhost:8080' }, undefined, async () => ({cwd:root,ownershipGeneration:'1'}));
  try {
    const scope = await host.listWorkspaces(), target = { session_id: 'A', active_node: 'node-A' };
    for (const path of ['docs/モルガン 解説.md', './docs/モルガン 解説.md', join(root, 'docs/モルガン 解説.md')])
      expect(await host.workbench(scope, { target, request: { kind: 'resolve', path } })).toEqual({ path: 'docs/モルガン 解説.md' });
    for (const path of [join(outside, 'secret'), '../secret', 'escape/secret', 'missing.md', 'docs', 'a\0b'])
      await expect(host.workbench(scope, { target, request: { kind: 'resolve', path } })).rejects.toThrow();
    await expect(host.workbench({ ...scope, authorityId: 'retired' }, { target, request: { kind: 'resolve', path: 'docs/モルガン 解説.md' } })).rejects.toThrow();
  } finally { await host.close(); }
});

it('successful close proves subprocesses reaped, not just the PTY leader killed', async () => {
  const service = new WorkspaceTerminals(fileURLToPath(new URL('../../target/debug/interactive-supervisor', import.meta.url)));
  services.push(service); const root=directory(),id=randomUUID();
  await service.request({session_id:'A',active_node:'node'},async()=>({cwd:root,ownershipGeneration:'1'}),{kind:'create',id,shell:'/bin/sh'});
  await service.request({session_id:'A',active_node:'node'},async()=>({cwd:root,ownershipGeneration:'1'}),{kind:'input',id,data:"sh -c 'trap \"\" TERM; printf \"CHILD_%s_READY\\n\" \"$$\"; read value'\r"});
  let cursor=0,output='',pid:number|undefined;
  while(pid===undefined){const result=await service.request({session_id:'A',active_node:'node'},async()=>({cwd:root,ownershipGeneration:'1'}),{kind:'poll',id,cursor});cursor=result.cursor!;output+=result.output;const match=/CHILD_(\d+)_READY/.exec(output);if(match)pid=Number(match[1]);if(result.exited)throw new Error('Child did not reach its input barrier');}
  await service.request({session_id:'A',active_node:'node'},async()=>({cwd:root,ownershipGeneration:'1'}),{kind:'close',id});
  expect(()=>process.kill(pid!,0)).toThrow();
});
it('PTY interrupt reaches managed foreground work while the supervisor and shell stay owned', async () => {
  const service = new WorkspaceTerminals(fileURLToPath(new URL('../../target/debug/interactive-supervisor', import.meta.url)));
  services.push(service); const root=directory(),id=randomUUID();
  await service.request({session_id:'A',active_node:'node'},async()=>({cwd:root,ownershipGeneration:'1'}),{kind:'create',id,shell:'/bin/sh'});
  await service.request({session_id:'A',active_node:'node'},async()=>({cwd:root,ownershipGeneration:'1'}),{kind:'input',id,data:"trap 'printf \"SHELL_%s\\n\" INTERRUPTED' INT; sh -c 'printf \"INTERRUPT_%s\\n\" READY; read value'\r"});
  let cursor=0,output='';
  while(!output.includes('INTERRUPT_READY')){const result=await service.request({session_id:'A',active_node:'node'},async()=>({cwd:root,ownershipGeneration:'1'}),{kind:'poll',id,cursor});cursor=result.cursor!;output+=result.output;if(result.exited)throw new Error('Terminal ended before interrupt');}
  await service.request({session_id:'A',active_node:'node'},async()=>({cwd:root,ownershipGeneration:'1'}),{kind:'input',id,data:'\x03'});
  while(!output.includes('SHELL_INTERRUPTED')){const result=await service.request({session_id:'A',active_node:'node'},async()=>({cwd:root,ownershipGeneration:'1'}),{kind:'poll',id,cursor});cursor=result.cursor!;output+=result.output;if(result.exited)throw new Error('Interrupt destroyed terminal ownership');}
  await service.request({session_id:'A',active_node:'node'},async()=>({cwd:root,ownershipGeneration:'1'}),{kind:'input',id,data:"printf 'AFTER_%s\\n' INTERRUPT\r"});
  while(!output.includes('AFTER_INTERRUPT')){const result=await service.request({session_id:'A',active_node:'node'},async()=>({cwd:root,ownershipGeneration:'1'}),{kind:'poll',id,cursor});cursor=result.cursor!;output+=result.output;if(result.exited)throw new Error('Interrupt destroyed terminal ownership');}
  await service.request({session_id:'A',active_node:'node'},async()=>({cwd:root,ownershipGeneration:'1'}),{kind:'close',id});
});

it.each(['Session deletion', 'active-node retirement'])('%s settles the owned real PTY through the native ownership event', async reason => {
  const root=directory(),id=randomUUID(),target={session_id:'A',active_node:'node-A'};
  let retire!: (session:string,retiredThrough:string)=>void, current=true;
  const retired=vi.spyOn(WorkspaceTerminals.prototype,'retireOwnership');
  const host=new LocalWorkspaceHost({registrations:[{id:'root',cwd:root,displayName:'Root'}],metadataFile:join(root,'metadata.json'),nativeFilesystem:'shared',transportToken:'test',endpoint:'ws://localhost:8080',terminalSupervisor:fileURLToPath(new URL('../../target/debug/interactive-supervisor',import.meta.url))},undefined,async()=>{if(!current)throw new Error(reason);return { cwd: root, ownershipGeneration: '1' };},async(_endpoint,_token,onRetired)=>{retire=onRetired;return async()=>{};});
  try {
    const scope=await host.listWorkspaces();
    await host.workbench(scope,{target,request:{kind:'create',id,shell:'/bin/sh'}});
    await host.workbench(scope,{target,request:{kind:'input',id,data:"printf 'OWNED_%s_READY\\n' \"$$\"\r"}});
    let cursor=0,output='',pid:number|undefined;
    while(pid===undefined){const result=await host.workbench(scope,{target,request:{kind:'poll',id,cursor}});if(!('cursor' in result))throw new Error('Missing terminal poll result');cursor=result.cursor!;output+=result.output;const match=/OWNED_(\d+)_READY/.exec(output);if(match)pid=Number(match[1]);}
    current=false;retire('A','1');expect(retired).toHaveBeenCalledWith('A','1');
    await retired.mock.results.at(-1)!.value;
    expect(()=>process.kill(pid!,0)).toThrow();
    await expect(host.workbench(scope,{target,request:{kind:'input',id,data:'echo stale\r'}})).rejects.toThrow(reason);
    await host.workbench(scope,{target,request:{kind:'close',id}});
  } finally {retired.mockRestore();await host.close();}
});

it.each(['replacement', 'ABA', 'coalesced'] as const)('delayed %s retirement preserves the successor real PTY', async scenario => {
  const root = directory();
  let native = { active_node: 'node-A', ownershipGeneration: '1' };
  let stage='workspace scope',failedStage:string|undefined,retiredThrough:string|undefined;
  const units:{id:string;node:string;generation:string;phase:string;cursor:number;polls:number;output:string;pid?:number}[]=[];
  onTestFailed(()=>console.error('PTY retirement failure',JSON.stringify({scenario,stage,failedStage,native,retiredThrough,units:units.map(unit=>({...unit,alive:unit.pid==null?undefined:(()=>{try{process.kill(unit.pid,0);return true;}catch{return false;}})()}))})));

  let retire!: (session: string, through: string) => void;
  const retirement = vi.spyOn(WorkspaceTerminals.prototype, 'retireOwnership');
  const host = new LocalWorkspaceHost({ registrations:[{id:'root',cwd:root,displayName:'Root'}], metadataFile:join(root,'metadata.json'), nativeFilesystem:'shared', transportToken:'test', endpoint:'ws://localhost:8080', terminalSupervisor:fileURLToPath(new URL('../../target/debug/interactive-supervisor',import.meta.url)) }, undefined,
    async (_endpoint,_token,target) => { if(target.active_node!==native.active_node)throw Error('Retired node'); return {cwd:root,ownershipGeneration:native.ownershipGeneration}; },
    async (_endpoint,_token,onRetired) => { retire=onRetired; return async()=>{}; });
  const scope = await host.listWorkspaces();
  const start = async () => {
    const target={session_id:'A',active_node:native.active_node},id=randomUUID();
    const unit:typeof units[number]={id,node:target.active_node,generation:native.ownershipGeneration,phase:'create',cursor:0,polls:0,output:''};units.push(unit);
    stage=`${unit.generation}: native supervisor admission`;
    await host.workbench(scope,{target,request:{kind:'create',id,shell:'/bin/sh'}});
    unit.phase='input';stage=`${unit.generation}: shell input`;

    // Exercise ownership retirement with a cooperative shell. TERM-resistant
    // descendants are covered above; serial grace periods are not a race barrier.
    await host.workbench(scope,{target,request:{kind:'input',id,data:"trap 'exit 0' TERM; printf 'OWNER_%s_READY\\n' \"$$\"\r"}});
    let cursor=0,output='';unit.phase='ready marker';stage=`${unit.generation}: OWNER marker`;
    for(;;){const result=await host.workbench(scope,{target,request:{kind:'poll',id,cursor}});if(!('cursor' in result))throw Error('Missing poll');cursor=result.cursor!;output+=result.output;unit.cursor=cursor;unit.polls++;unit.output=output.slice(-1024);const match=/OWNER_(\d+)_READY/.exec(output);if(match){unit.pid=Number(match[1]);unit.phase='ready';return {target,id,pid:unit.pid,cursor};}if(result.exited)throw Error('Shell exited before its OWNER marker');}
  };
  try {
    const first=await start();
    native={active_node:'node-B',ownershipGeneration:'2'}; // Hold A's publication at the observer boundary.
    const middle=scenario==='coalesced'?await start():undefined;
    if(scenario!=='replacement')native={active_node:scenario==='ABA'?'node-A':'node-C',ownershipGeneration:'3'};
    const successor=await start();
    retiredThrough=scenario==='coalesced'?'2':'1';stage='native retirement physical settlement';
    retire('A',retiredThrough);
    await retirement.mock.results.at(-1)!.value;
    stage='retired and successor PID assertions';
    expect(()=>process.kill(first.pid,0)).toThrow();
    if(middle)expect(()=>process.kill(middle.pid,0)).toThrow();
    expect(()=>process.kill(successor.pid,0)).not.toThrow();
    stage='successor input';
    await host.workbench(scope,{target:successor.target,request:{kind:'input',id:successor.id,data:"printf 'SUCCESSOR_%s\\n' FUNCTIONAL\r"}});
    let output='',cursor=successor.cursor;stage='successor functional output';
    while(!output.includes('SUCCESSOR_FUNCTIONAL')){const result=await host.workbench(scope,{target:successor.target,request:{kind:'poll',id:successor.id,cursor}});if(!('cursor' in result)||result.exited)throw Error('Successor terminated');cursor=result.cursor!;output+=result.output;const unit=units.at(-1)!;unit.cursor=cursor;unit.polls++;unit.output=output.slice(-1024);}
    stage='stale terminal refusal';
    await expect(host.workbench(scope,{target:successor.target,request:{kind:'input',id:first.id,data:'stale\r'}})).rejects.toThrow('belong');
    // Ownership assertions are complete. Exit the surviving shell explicitly
    // instead of adding another TERM grace period to final Host cleanup.
    stage='successor cooperative exit';
    await host.workbench(scope,{target:successor.target,request:{kind:'input',id:successor.id,data:'exit\r'}});
    for(;;){const result=await host.workbench(scope,{target:successor.target,request:{kind:'poll',id:successor.id,cursor}});if(!('cursor' in result))throw Error('Missing terminal poll result');cursor=result.cursor!;if(result.exited)break;}
    expect(()=>process.kill(successor.pid,0)).toThrow();
  } catch(error){failedStage=stage;throw error;} finally {stage='Host close physical settlement';try{await host.close();stage='Host closed';}finally{retirement.mockRestore();}}
// Up to three real supervisor/PTY units must be admitted, exercised and
// physically reaped. Match the native supervisor boundary-test budget; the
// default 5s can expire during finally and restore a successor test's spy.
}, 20_000);

it.each(['native loss', 'Host shutdown'] as const)('%s fences a held native read and stale observer callbacks', async reason => {
  const root=directory(),target={session_id:'A',active_node:'node-A'};
  let release!:()=>void,reached!:()=>void,retire!:(session:string,through:string)=>void,lost!:()=>void;
  const held=new Promise<void>(resolve=>{release=resolve;}),reading=new Promise<void>(resolve=>{reached=resolve;});
  const request=vi.spyOn(WorkspaceTerminals.prototype,'request'),retirement=vi.spyOn(WorkspaceTerminals.prototype,'retireOwnership');
  const config={registrations:[{id:'root',cwd:root,displayName:'Root'}],metadataFile:join(root,'metadata.json'),nativeFilesystem:'shared' as const,transportToken:'test',endpoint:'ws://localhost:8080',terminalSupervisor:'/unused'};
  const host=new LocalWorkspaceHost(config,undefined,async()=>{reached();await held;return {cwd:root,ownershipGeneration:'1'};},async(_e,_t,r,l)=>{retire=r;lost=l;return async()=>{};});
  const scope=await host.listWorkspaces();
  const work=host.workbench(scope,{target,request:{kind:'create',id:randomUUID(),shell:'/bin/sh'}});
  const failed=expect(work).rejects.toThrow(reason==='native loss'?'retired':'replaced');
  await reading;
  if(reason==='native loss')lost();else await host.close();
  release();await failed;
  const replacement=new LocalWorkspaceHost({...config,metadataFile:join(root,'replacement.json')},undefined,async()=>({cwd:root,ownershipGeneration:'2'}),async()=>async()=>{});
  const nextScope=await replacement.listWorkspaces();
  retire('A','100');lost();
  expect(retirement).not.toHaveBeenCalled();
  expect(await replacement.workbench(nextScope,{target,request:{kind:'terminals'}})).toMatchObject({terminals:[]});
  expect(request).toHaveBeenCalledTimes(2);
  await replacement.close();
  if(reason==='native loss')await expect(host.close()).rejects.toThrow('settlement failed');
  request.mockRestore();retirement.mockRestore();
});

it('Desktop admission authorizes a location; delayed application pathname resolution is explicitly best-effort', async () => {
 const {DesktopAdapter}=await import('../host/desktop');
 const root=directory(),outside=directory(),path=join(root,'file.txt');
 writeFileSync(path,'admitted object');writeFileSync(join(outside,'replacement'),'later object');
 let resolve!:()=>void,reached!:()=>void;
 const held=new Promise<void>(done=>{resolve=done;}),entered=new Promise<void>(done=>{reached=done;});
 const launch=vi.fn(async (spec:{args:string[]})=>{
   reached();await held;
   // Model the external application resolving its argv only after admission.
   expect(readFileSync(spec.args.at(-1)!,'utf8')).toBe('later object');
   return {status:'spawned' as const};
 });
 const adapter=new DesktopAdapter({platform:'linux',env:{PATH:'/bin',DISPLAY:':0'},executable:path=>path,launch});
 const host=new LocalWorkspaceHost({registrations:[{id:'root',cwd:root,displayName:'Root'}],metadataFile:join(root,'metadata.json'),nativeFilesystem:'shared',transportToken:'test',endpoint:'ws://localhost:8080'},adapter,async()=>({cwd:root,ownershipGeneration:'1'}));
 try {
  const scope=await host.listWorkspaces();
  const work=host.workbench(scope,{target:{session_id:'A',active_node:'node-A'},request:{kind:'open',path:'file.txt',directory:false,application:'code'}});
  await entered;renameSync(path,join(root,'original.txt'));symlinkSync(join(outside,'replacement'),path);
  resolve();await work;
  expect(readFileSync(join(root,'original.txt'),'utf8')).toBe('admitted object');expect(launch).toHaveBeenCalledOnce();
  await expect(host.workbench(scope,{target:{session_id:'A',active_node:'node-A'},request:{kind:'open',path:'file.txt',directory:false,application:'code'}})).rejects.toThrow();
  expect(launch).toHaveBeenCalledOnce();
 } finally {resolve();await host.close();}
});
