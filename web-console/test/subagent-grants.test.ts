import { expect, it } from 'vitest';
import { toggleInheritance } from '../src/app/resources/subagents/grants';

it('keeps the main exposure and exact selection when making native and MCP tools independent', () => {
  const value = {
    inherit: { native: true, mcp: true },
    exceptions: { native: { bash: false }, mcp_tools: { git: { remove: false, inspect: true }, docs: { fetch: true } } },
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
    git: { exposure: 'code_mode', selection: ['log', 'inspect'] },
    docs: { exposure: 'direct', selection: ['fetch'] },
  });
  expect(mcp.exceptions).toEqual({ native: value.exceptions.native });
});

it('enables only explicit tools from a disabled parent server unless the child blocks the server', () => {
  const policy = { exposure: 'disabled', selection: 'all', tool_exposure: { run: 'disabled' } } as const;
  const mcp = toggleInheritance({
    inherit: { mcp: true }, exceptions: { mcp: { blocked: false }, mcp_tools: { docs: { run: true }, blocked: { run: true } } },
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
