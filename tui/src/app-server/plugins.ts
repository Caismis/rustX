import type { PluginInventoryPage, PluginInventoryItem, PluginList, PluginSection } from '../../../protocol/app-server/v104.ts';
import { AppServerClient, AppServerRequestError } from './client.ts';

/** Assemble one inventory cut. A cursor covers one section, but the revision covers them all. */
export async function readPluginInventory(client: AppServerClient, target: PluginList['target'], binding: string | undefined, current: () => boolean) {
  for (let attempt = 0; ; attempt++) {
    let head: PluginInventoryPage | undefined;
    const data: PluginInventoryItem[] = [];
    async function read(section?: PluginSection) {
      let cursor: string | null | undefined;
      do {
        if (!current()) throw new Error('Plugin view closed.');
        const { page } = await client.call('plugin/list', {
          target, limit: 32, cursor, ...(section && { binding, section }),
        }, 'plugins');
        const observed = page.target;
        if (observed.kind !== target.kind || (target.kind === 'workspace' && observed.kind === 'workspace' && (observed.directory !== target.directory || observed.execution_session !== target.execution_session)) || (target.kind === 'session' && observed.kind === 'session' && observed.session_id !== target.session_id)) {
          throw new Error('Plugin inventory belongs to a different scope.');
        }
        if (head && head.revision !== page.revision) throw new ChangedInventory();
        head ??= page;
        data.push(...page.data);
        cursor = page.next_cursor;
      } while (cursor);
    }
    try {
      await read();
      const entries = data.flatMap(item => item.kind === 'entry' ? [item.item] : []);
      const entry = entries.find(row => row.binding === binding);
      if (entry) for (const section of ['references', 'skills', 'mcp', 'resources', 'diagnostics'] as const) await read(section);
      return {
        page: head!, entries, entry,
        references: data.flatMap(item => item.kind === 'reference' ? [item.item] : []),
        components: data.flatMap(item => item.kind === 'component' ? [item.item] : []),
        diagnostics: data.flatMap(item => item.kind === 'diagnostic' ? [item.item] : []),
      };
    } catch (error) {
      const conflict = error instanceof ChangedInventory || (error instanceof AppServerRequestError && error.kind === 'source_conflict');
      if (!conflict || attempt || !current()) throw error;
    }
  }
}

class ChangedInventory extends Error {
  constructor() { super('Plugin inventory changed during inspection. Refresh to read the new revision.'); }
}
export type PluginInventory = Awaited<ReturnType<typeof readPluginInventory>>;
