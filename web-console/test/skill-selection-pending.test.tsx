// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from '@testing-library/react';
import type { MethodResult, SourceSettings } from '../../protocol/app-server/v105';
import { AgentResources } from '../src/app/resources/subagents/AgentResources';
import { useSkillCatalog } from '../src/app/resources/skills/useSkillCatalog';
import { cfg3Source } from './cfg3-data';
import { cfg3Client } from './cfg3-fixture';

afterEach(cleanup);

function skillPage(names: string[]): MethodResult {
  return {
    type: 'skills',
    authority: 'authoring',
    page: {
      data: names.map(name => ({
        catalog: { name, description: name, location: `/skills/${name}/SKILL.md` },
        provenance: { name, source: 'user' as const, location: `/skills/${name}/SKILL.md`, shadowed: [] },
        metadata_revision: 'skill-1',
        disable_model_invocation: false,
        enabled_by_default: true,
      })),
      revision: 'skills-1',
      diagnostics: [],
      diagnostics_truncated: false,
      next_offset: null,
    },
  } as MethodResult;
}

function userSource(revision: string): SourceSettings {
  const source = cfg3Source();
  source.target = { kind: 'user' };
  source.user!.revision = revision;
  return source;
}

function gatedClient(held: 'user' | 'workspace' = 'user') {
  let releaseSecond!: (page: MethodResult) => void;
  const second = new Promise<MethodResult>(resolve => { releaseSecond = resolve; });
  let lists = 0;
  const subject = cfg3Client(async operation => {
    if (operation.method !== 'skills/list') return;
    if (operation.params.target.kind !== held) return skillPage(['a', 'b']);
    lists += 1;
    if (lists === 1) return skillPage(['a', 'b']);
    return second;
  });
  return { ...subject, releaseSecond, lists: () => lists };
}

it('keeps Workspace Skill replies scoped to the requested Session at the same path', async () => {
  const source = userSource('rev-1');
  source.target = { kind: 'workspace', directory: '/workspace/A' };
  let resolvePrevious!: (page: MethodResult) => void;
  const previous = new Promise<MethodResult>(resolve => { resolvePrevious = resolve; });
  const sessions: (string | null | undefined)[] = [];
  const { client } = cfg3Client(async operation => {
    if (operation.method !== 'skills/list') return;
    const session = operation.params.execution_session;
    sessions.push(session);
    return session === 'session-a' ? previous : skillPage(['current']);
  });
  const { result, rerender } = renderHook(
    ({ session }) => useSkillCatalog(client, source, true, 'workspace', 0, session),
    { initialProps: { session: 'session-a' } },
  );
  await waitFor(() => expect(sessions).toEqual(['session-a']));
  rerender({ session: 'session-b' });
  await waitFor(() => expect(result.current?.skills.map(skill => skill.catalog.name)).toEqual(['current']));
  await act(async () => resolvePrevious(skillPage(['retired'])));
  expect(result.current?.skills.map(skill => skill.catalog.name)).toEqual(['current']);
  expect(sessions).toEqual(['session-a', 'session-b']);
});

it('detaches inherited skills only after the new catalog arrives', async () => {
  const subject = gatedClient();
  const first = userSource('1');
  const next = userSource('2');
  first.agent_resources = { hooks: [], plugins: [], skills: ['a'] };
  next.agent_resources = { hooks: [], plugins: [], skills: ['a', 'new'] };
  let patch: unknown;
  const editor = (source: SourceSettings) => <AgentResources source={source} scope="user" active disabled={false}
    client={subject.client} value={{ inherit: { skills: true } }} change={value => { patch = value; }} />;
  const page = render(editor(first));
  const toggle = () => screen.getByRole('switch', { name: 'Skills inherit from main agent' });
  await waitFor(() => expect(toggle().hasAttribute('data-disabled')).toBe(false));
  page.rerender(editor(next));
  expect(toggle().hasAttribute('data-disabled')).toBe(true);
  await act(async () => subject.releaseSecond(skillPage(['a', 'new'])));
  fireEvent.click(toggle());
  expect(patch).toMatchObject({ skills: ['a', 'new'] });
});

it('keeps all standalone skills when the plugin snapshot cannot be completed', async () => {
  const subject = cfg3Client(async operation => {
    if (operation.method === 'skills/list') throw new Error('catalog unavailable');
  });
  const source = userSource('failed');
  source.agent_resources = { hooks: [], skills: ['standalone'], plugins: [
    { binding: 'cad', workspace: false, enabled: true, skills: ['cad:draw'], mcp: ['docs'], hooks: [] },
  ] };
  let patch: unknown;
  render(<AgentResources source={source} scope="user" active disabled={false} client={subject.client}
    value={{ inherit: { plugins: true }, skills: 'all' }} change={value => { patch = value; }} />);
  await screen.findAllByText('Could not load skills.');
  const toggle = screen.getByRole('switch', { name: 'Plugins inherit from main agent' });
  expect(toggle.hasAttribute('data-disabled')).toBe(true);
  fireEvent.click(toggle);
  expect(patch).toBeUndefined();
});
