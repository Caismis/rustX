// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import type { MethodResult, SourceSettings } from '../../protocol/app-server/v108';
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
