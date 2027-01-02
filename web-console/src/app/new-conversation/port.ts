import { UploadFailure } from '../../client/uploads';
import { RequestNotDispatched } from '../../client/errors';
import { modelPreferences } from '../model-preference';
import { sameEndpoint } from '../../../shared/workspaces/endpoint';
import type { AppServerClient } from '../../client/app-server';
import { sameTarget } from '../../../../protocol/app-server/attachment-identity';
import type { ProductHostWorkspaces } from '../../../shared/workspaces/host';
import type { AttachmentTarget } from '../../../../protocol/app-server/v109';
import type { FirstSubmitPort } from './first-submit';

export function firstSubmitPort(client: AppServerClient, host: ProductHostWorkspaces, navigationCurrent: () => boolean, preparePublication: () => ((id: string) => (() => boolean) | void), existing = false): FirstSubmitPort {
  const { generation, authorityRevision, endpoint } = client.getSnapshot();
  let target: AttachmentTarget | undefined;
  let navigation = navigationCurrent;
  let publication: { id: string } | undefined;
  let opened: ReturnType<typeof preparePublication> | undefined;
  let createdWorkspace: { id: string; authority: string; files: boolean } | undefined;
  const current = () => {
    const state = client.getSnapshot();
    return navigation() && state.endpoint === endpoint && state.connection === 'connected' && state.generation === generation && (existing || state.authorityRevision === authorityRevision)
      && (!target || sameTarget(state.views[target.session_id]?.target, target));
  };
  const viable = () => {
    const state = client.getSnapshot();
    return navigation() && state.endpoint === endpoint && state.generation === generation;
  };
  const requireCurrent = () => { if (!current()) throw new Error('New Conversation authority changed. Inspect Sessions; do not replay.'); };
  const bindSession = (session: { id: string; conversation: string }) => {
    requireCurrent(); const attached = client.target(session.id);
    if (attached.conversation_id !== session.conversation) throw new Error('Retained upload belongs to another Conversation');
    target = attached;
  };
  return {
    current,
    viable,
    async readExisting(id) {
      const view = client.getSnapshot().views[id];
      if (view?.nodeId && view.nodeConversationId) return {id,node:view.nodeId,conversation:view.nodeConversationId};
      const {session} = await client.request({method:'session/read',params:{session_id:id}},'session',undefined,current);
      requireCurrent();
      if (view?.nodeId && view.nodeId !== session.active_node) throw new RequestNotDispatched('Submission node changed.');
      return {id,node:session.active_node,conversation:session.active_conversation_id};
    },
    async create(draft, acknowledged) {
      opened = preparePublication();
      const { workspaceId } = draft;
      if (!endpoint || !workspaceId) throw new Error('Choose a registered Workspace first.');
      const catalog = await host.listWorkspaces();
      if (!sameEndpoint(catalog.endpoint, endpoint) || !catalog.workspaces.some(workspace => workspace.id === workspaceId)) throw new Error('Workspace authority changed before submission.');
      const authority = draft.workspaceAuthority ?? catalog.authorityId;
      if (authority !== catalog.authorityId) throw new Error('Workspace Host authority changed before submission.');
      const { cwd } = await host.resolveWorkspace(workspaceId, endpoint);
      requireCurrent();
      createdWorkspace = { id: workspaceId, authority: catalog.authorityId, files: draft.files.length > 0 };
      const result = await client.request({ method: 'thread/start', params: { settings: { cwd, ...(draft.model ? { model: draft.model } : {}) } } }, 'session_transition', result => {
        acknowledged({ id: result.session.id, node: result.session.active_node, conversation: result.session.active_conversation_id, diagnostic: result.durability_diagnostic ?? undefined });
        const state = client.getSnapshot();
        if (draft.model && state.endpoint === endpoint && state.authorityRevision === authorityRevision) modelPreferences().select(endpoint, draft.model);
      }, { current, validate: async signal => {
        const fresh = await host.listWorkspaces(signal);
        if (!current() || fresh.authorityId !== authority || !sameEndpoint(fresh.endpoint, endpoint)) return false;
        if (!fresh.workspaces.some(workspace => workspace.id === workspaceId)) throw new RequestNotDispatched('Workspace registration was removed before submission.');
        const resolved = await host.resolveWorkspace(workspaceId, endpoint);
        return current() && resolved.cwd === cwd;
      } });
      return { id: result.session.id, node: result.session.active_node, conversation: result.session.active_conversation_id, diagnostic: result.durability_diagnostic ?? undefined };
    },
    handoff(session) {
      const state = client.getSnapshot();
      if (!navigation() || state.endpoint !== endpoint || state.authorityRevision !== authorityRevision) throw new Error('Navigation authority changed. No operation was replayed.');
      client.rememberSession(session.id);
      publication = session;
    },
    async attach(session) {
      if (existing) {
        await client.ensureAttached(session.id, current);
        bindSession(session);
      } else {
        const workspace = createdWorkspace;
        if (workspace) {
          const catalog = await host.listWorkspaces();
          requireCurrent();
          if (catalog.authorityId !== workspace.authority || !sameEndpoint(catalog.endpoint, endpoint)
            || !catalog.workspaces.some(entry => entry.id === workspace.id)) {
            throw new RequestNotDispatched('Workspace registration was removed before attachment.');
          }
        }
        if (workspace && !workspace.files) target = await client.routeCreated(session, current);
        else await client.attach(session.id, session.node, current, attached => { target = attached; });
      }
      requireCurrent();
      if (!target) throw new Error('Created Session was not attached.');
      if (target.conversation_id !== session.conversation) throw new Error('Created Session attached a different Conversation.');
      if (publication) { navigation = opened!(publication.id) ?? navigation; publication = undefined; }
      requireCurrent();
    },
    async upload(session, file, acknowledged, operation) { try { bindSession(session); } catch (error) { throw new UploadFailure('failed', error); } const [uploaded] = await client.upload(session.id, [file], { current, acknowledged: files => { if (files[0]) acknowledged(files[0].receipt); } }, operation); if (!uploaded) throw new Error('Upload receipt missing; inspect native state.'); return uploaded.receipt; },
    status: async (session, operation) => { bindSession(session); const result = await client.uploadStatus(session.id, operation); requireCurrent(); return result; },
    async send(session, draft, receipts, acknowledged, rejected) {
      requireCurrent();
      const submittedTarget = {session_id:session.id, node_id:session.node, conversation_id:session.conversation};
      const admission = existing || !createdWorkspace ? await client.admitSessionOperation(session.id, current) : {
        current,
        validate: async (signal: AbortSignal) => {
          const catalog = await host.listWorkspaces(signal);
          if (!catalog.workspaces.some(entry => entry.id === createdWorkspace?.id)) {
            throw new RequestNotDispatched('Workspace registration was removed before sending.');
          }
          return current() && catalog.authorityId === createdWorkspace?.authority && sameEndpoint(catalog.endpoint,endpoint);
        }
      };
      if (!admission) throw new RequestNotDispatched('Workspace authority changed before sending.');
      draft.submission?.bind(submittedTarget, JSON.stringify([generation, target ?? submittedTarget]), receipts);
      const sending = client.send(session.id, draft.text, receipts, draft.submission?.delivery ?? 'send', {
        destination: submittedTarget, dispatchCurrent: admission, rejected,
        acknowledged: acceptance => {
          draft.submission?.accepted(acceptance, submittedTarget);
          acknowledged(acceptance);
        },
      });
      if (existing && client.getSnapshot().views[session.id]?.passiveHistory === 'observing') {
        void client.ensureAttached(session.id, current).catch(() => {});
      }
      await sending;
    },
  };
}
