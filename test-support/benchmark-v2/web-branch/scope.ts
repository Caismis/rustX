// @vitest-environment node
import { expect, it } from 'vitest';
import { createActor, waitFor } from 'xstate';
import { workflowLibraryMachine } from '../src/app/workflows/machines/library';

it('scope keeps workspace files after the user list returns late', async () => {
  const user = Promise.withResolvers<void>();
  const started = Promise.withResolvers<void>();
  const workspace = { kind: 'workspace', workspaceId: 'w' } as const;
  const actor = createActor(workflowLibraryMachine, { input: {
    scope: { kind: 'user' },
    ports: scope => ({ scope, list: async () => {
      if (scope.kind === 'user') {
        started.resolve();
        await user.promise;
      }
      return { files: [{ file_name: `${scope.kind}.yaml` }] };
    } }),
  } }).start();
  try {
    actor.send({ type: 'ACTIVATE' });
    await started.promise;
    actor.send({ type: 'SCOPE', scope: workspace });
    await new Promise(resolve => setTimeout(resolve, 0));
    user.resolve();
    await waitFor(actor, state => state.matches('ready'), { timeout: 1000 });
    await new Promise(resolve => setTimeout(resolve, 0));
    const { scope, observation } = actor.getSnapshot().context;
    expect(scope).toEqual(workspace);
    expect(observation?.listing.files.map(file => file.file_name), 'late user listing accepted').toEqual(['workspace.yaml']);
  } finally { actor.stop(); }
});
