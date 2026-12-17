import { expect, it } from 'vitest';
import { toggleInheritance, rebindDraft, sourceIdentity } from '../src/app/resources/subagents/grants';

it('keeps the main exposure and exact selection when making native and MCP tools independent', () => {
  const value = {
    inherit: { native: true, mcp: true },
    exceptions: { native: { bash: 'disabled' }, mcp_tools: { git: { remove: 'disabled', inspect: 'direct' }, docs: { fetch: 'direct' } } },
    tools: { sources: { 'plugin:cad:tools': { exposure: 'direct', selection: 'all' } } },
  } as const;
  const native = toggleInheritance(value, 'native', [
    { id: 'read', exposure: 'code_mode', root: true }, { id: 'bash', root: true },
  ], false);
  expect(native.tools?.native).toEqual({ read: 'code_mode' });
  expect(native.exceptions).toEqual({ mcp_tools: value.exceptions.mcp_tools });
  const mcp = toggleInheritance(value, 'mcp', [
    { id: 'git', root: true, policy: { exposure: 'code_mode', selection: ['remove', 'log'] } },
    { id: 'docs', root: false },
  ], false);
  expect(mcp.tools?.sources).toEqual({
    ...value.tools.sources,
    git: { exposure: 'code_mode', selection: ['log', 'inspect'], tool_exposure: { inspect: 'direct' } },
    docs: { exposure: 'direct', selection: ['fetch'] },
  });
  expect(mcp.exceptions).toEqual({ native: value.exceptions.native });
});

it('enables only explicit tools from a disabled parent server unless the child blocks the server', () => {
  const policy = { exposure: 'disabled', selection: 'all', tool_exposure: { run: 'disabled' } } as const;
  const mcp = toggleInheritance({
    inherit: { mcp: true }, exceptions: { mcp: { blocked: 'disabled' }, mcp_tools: { docs: { run: 'direct' }, blocked: { run: 'direct' } } },
  }, 'mcp', [{ id: 'docs', root: false, policy }, { id: 'blocked', root: false, policy }], false);
  expect(mcp.tools?.sources).toEqual({ docs: { exposure: 'direct', selection: ['run'] }, blocked: policy });
});

it('clears individual plugin grants when switching to whole-plugin control', () => {
  const policy = { exposure: 'direct', selection: 'all' } as const;
  const changes = toggleInheritance({
    tools: { sources: { 'plugin:cad:docs': policy, docs: policy } }, skills: ['cad:draw', 'review'],
  }, 'plugins', [{ id: 'cad', root: false, parts: [
    { kind: 'skills', name: 'cad:draw' }, { kind: 'mcp', name: 'docs', sourceId: 'plugin:cad:docs' },
  ] }], true);
  expect(changes.tools?.sources).toEqual({ docs: policy });
  expect(changes.skills).toEqual(['review']);
});

it('detaches only the plugin parts used by the main agent', () => {
  const policy = { exposure: 'code_mode', selection: ['show'] as [string] } as const;
  const patch = toggleInheritance({ inherit: { plugins: true }, skills: ['review'] }, 'plugins', [
    { id: 'cad', root: true, parts: [
      { kind: 'skills', name: 'cad:draw', root: true },
      { kind: 'mcp', name: 'docs', sourceId: 'plugin:cad:docs', root: true, policy },
      { kind: 'mcp', name: 'admin', sourceId: 'plugin:cad:admin', root: false },
    ] },
  ], false);
  expect(patch.plugins).toEqual([]);
  expect(patch.skills).toEqual(['review', 'cad:draw']);
  expect(patch.tools?.sources).toEqual({ 'plugin:cad:docs': policy });
});

it('keeps explicit grants usable in direct mode without changing other inherited tools', () => {
  const value = { inherit: { native: true, mcp: true }, tools: { mode: 'direct' },
    exceptions: { native: { read: 'direct' }, mcp_tools: { docs: { inspect: 'direct' } } } } as const;
  const native = toggleInheritance(value, 'native', [
    { id: 'read', exposure: 'code_mode', root: true }, { id: 'edit', exposure: 'code_mode', root: true },
  ], false);
  expect(native.tools?.native).toEqual({ read: 'direct', edit: 'code_mode' });
  const mcp = toggleInheritance(value, 'mcp', [
    { id: 'docs', root: true, policy: { exposure: 'code_mode', selection: 'all' } },
  ], false);
  expect(mcp.tools?.sources?.docs).toEqual({ exposure: 'code_mode', selection: 'all', tool_exposure: { inspect: 'direct' } });
});

it('uses the inherited mode without authoring it when detaching native and MCP tools', () => {
  const draft = { inherit: { native: true, mcp: true },
    exceptions: { native: { read: 'direct' }, mcp_tools: { docs: { show: 'direct' } } } } as const;
  const native = toggleInheritance(draft, 'native', [{ id: 'read', root: true, exposure: 'code_mode' }], false);
  const mcp = toggleInheritance({ ...draft, ...native }, 'mcp', [
    { id: 'docs', root: true, policy: { exposure: 'code_mode', selection: 'all' } },
  ], false);
  expect(JSON.parse(JSON.stringify(mcp.tools))).toEqual({
    native: { read: 'direct' },
    sources: { docs: { exposure: 'code_mode', selection: 'all', tool_exposure: { show: 'direct' } } },
  });
});

it('drops same-name grants when switching owners without changing unrelated sources', () => {
  const global = { owner: 'user', path: '/user/mcp.toml', name: 'docs' } as const;
  const local = { owner: 'workspace', path: '/repo/mcp.toml', name: 'docs' } as const;
  const origins = new Map([['docs', sourceIdentity(global)]]);
  const policy = { exposure: 'direct', selection: 'all' } as const;
  const draft = { tools: { sources: { docs: policy, other: policy } } };
  expect(rebindDraft(draft, origins, [global])).toEqual(draft);
  expect(rebindDraft(draft, origins, [local]).tools.sources).toEqual({ other: policy });
  const inherited = { inherit: { mcp: true }, exceptions: { mcp_tools: { docs: { run: 'direct' } } } } as const;
  expect(rebindDraft(inherited, origins, [local]).exceptions).toEqual({ mcp: { docs: 'disabled' }, mcp_tools: {} });
});

it('keeps a paused server script-only across serialization and preserves resource access when changing tool scope', async () => {
  const { selectTools, toggleSource } = await import('../src/app/resources/shared/sourcePolicy');
  const initial = { exposure: 'code_mode', selection: 'all', tool_exposure: { write: 'disabled' } } as const;
  const restored = toggleSource(JSON.parse(JSON.stringify(toggleSource(initial, false))), true);
  expect(restored).toEqual(initial);
  expect(selectTools(restored, ['read']).resources).toBe(true);
  expect(selectTools({ exposure: 'direct', selection: ['read'] }, 'all').resources).toBe(false);
});

it('keeps script-only exceptions when detaching in direct mode', () => {
  const value = { tools: { mode: 'direct' }, inherit: { native: true, mcp: true },
    exceptions: { native: { read: 'code_mode' }, mcp: { docs: 'code_mode' }, mcp_tools: { docs: { write: 'disabled' } } } } as const;
  expect(toggleInheritance(value, 'native', [{ id: 'read', root: false }], false).tools?.native).toEqual({ read: 'code_mode' });
  expect(toggleInheritance(value, 'mcp', [{ id: 'docs', root: false }], false).tools?.sources?.docs)
    .toEqual({ exposure: 'code_mode', selection: 'all', tool_exposure: { write: 'disabled' } });
});

it('retains only active hook members when detaching a partially selected plugin', () => {
  const patch = toggleInheritance({ inherit: { plugins: true } }, 'plugins', [
    { id: 'docs', root: true, exposure: 'code_mode', parts: [
      { kind: 'hooks', root: true, name: 'user:docs:lint' },
      { kind: 'mcp', name: 'repository', root: false },
    ] },
  ], false);
  expect(patch.hooks).toEqual(['user:docs:lint']);
  expect(patch.plugins).toEqual([]);
  expect(patch.code_mode_plugins).toEqual([]);
});

it('preserves script exposure when detaching a disabled server exception', () => {
  const patch = toggleInheritance({ inherit: { mcp: true }, exceptions: { mcp: { docs: 'disabled' } } }, 'mcp', [
    { id: 'docs', root: true, policy: { selection: 'all', exposure: 'code_mode' } },
  ], false);
  expect(patch.tools?.sources?.docs).toEqual({ selection: 'all', exposure: 'disabled', resume_code_mode: true });
});
