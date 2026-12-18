import { randomUuid } from '../../../../../protocol/app-server/random';
import type { Diagnostic } from '@astral-sh/ruff-wasm-web';
import { useReadSnapshot } from '../../useReadSnapshot';

export type Issue = Diagnostic & { name: string };
export const warning = (issue: Issue) => ['F401', 'F841', 'W291', 'E401', 'E402'].includes(issue.code ?? '');

export function useChecks(files: Record<string, string>, active: boolean) {
  const session = useReadSnapshot<{ worker: Worker; cache: Map<string, { text: string; issues: Issue[] }> } | null>(
    (signal, publish) => {
      try {
        const instance = new Worker(new URL('./ruff.worker.ts', import.meta.url), { type: 'module' });
        signal.addEventListener('abort', () => instance.terminate());
        publish({ worker: instance, cache: new Map() });
      } catch {
        publish(null);
      }
    },
    [],
    active,
  );
  return useReadSnapshot<{ issues?: Issue[]; error?: string }>(
    (signal, publish) => {
      if (!session) {
        if (session === null) publish({ error: 'Ruff' });
        return;
      }
      const { worker, cache } = session;
      const names = Object.keys(files).filter(name => name.endsWith('.py'));
      for (const name of cache.keys()) if (!Object.hasOwn(files, name)) cache.delete(name);
      const changed = names.filter(name => cache.get(name)?.text !== files[name]);
      const complete = () => publish({ issues: names.flatMap(name => cache.get(name)?.issues ?? []) });
      if (!changed.length) return complete();
      const id = randomUuid();
      worker.addEventListener(
        'message',
        ({ data }: MessageEvent<{ id: string; issues?: Issue[]; error?: string }>) => {
          if (data.id !== id) return;
          if (!data.issues) return publish({ error: data.error || 'Ruff' });
          for (const name of changed) cache.set(name, { text: files[name], issues: data.issues.filter(issue => issue.name === name) });
          complete();
        },
        { signal },
      );
      worker.addEventListener('error', event => publish({ error: event.message || 'Ruff' }), { signal });
      const timer = setTimeout(() => worker.postMessage({ id, files: Object.fromEntries(changed.map(name => [name, files[name]])) }), 280);
      signal.addEventListener('abort', () => clearTimeout(timer));
    },
    [session, files],
    active,
  );
}
