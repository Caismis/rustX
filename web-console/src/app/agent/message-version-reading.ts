import { useReadSnapshot } from '../useReadSnapshot';
import type { AttachmentTarget, SessionMessageVersionFamily, SessionMessageVersionsPage } from '../../../../protocol/app-server/v110';
import { sameTarget } from '../../../../protocol/app-server/attachment-identity';
import { canonicalLocatorKey } from '../../../../protocol/app-server/content-identity';
import type { AppServerClient } from '../../client/app-server';

const empty = new Map<string, SessionMessageVersionFamily>();

/** Read sparse version families once per native reading owner, independently of transcript paging. */
export function useMessageVersions(client: AppServerClient, selection?: {
  id: string; nodeId?: string; conversation_id: string; generation: number; target?: AttachmentTarget; revision?: number;
}) {
  const { id, nodeId, conversation_id: conversation, generation, target, revision } = selection ?? {};
  return useReadSnapshot<ReadonlyMap<string, SessionMessageVersionFamily>>((signal, publish) => {
    if (!id || !nodeId || !conversation) return;
    const current = () => {
      const state = client.getSnapshot();
      const view = state.views[id];
      return !signal.aborted && state.generation === generation && state.connection === 'connected' && view?.nodeId === nodeId
        && view.attachmentIntentRevision === revision && (target ? sameTarget(view.target, target)
          : view.passiveHistory === 'observing' && view.nodeConversationId === conversation);
    };
    void (async () => {
      const versions = new Map<string, SessionMessageVersionFamily>();
      let offset = 0;
      while (current()) {
        const result = await client.request({ method: 'session/messageVersions', params: {
          session_id: id, node_id: nodeId, offset, limit: 32,
        } }, 'session_message_versions', undefined, current);
        const page: SessionMessageVersionsPage = result.page;
        if (!current()) return;
        if (page.versions.length > 32 || page.next_offset != null && page.next_offset !== offset + page.versions.length
          || page.next_offset === offset) throw new Error('Invalid message version page.');
        for (const family of page.versions) {
          const version = family.current;
          if (version.node_id !== nodeId || version.conversation_id !== conversation) continue;
          versions.set(canonicalLocatorKey(version.boundary), family);
          if (version.message_id) versions.set(canonicalLocatorKey({ type: 'by_message_id', message_id: version.message_id }), family);
        }
        if (page.next_offset == null) break;
        offset = page.next_offset;
      }
      if (current()) publish(versions);
    })().catch(() => {});
  }, [client, id, nodeId, conversation, generation, target, revision], !!selection) ?? empty;
}
