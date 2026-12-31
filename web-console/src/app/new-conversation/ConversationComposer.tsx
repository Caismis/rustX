import { message, displayText, type Message } from '../../locale/translation';
import { useTranslation, useNotice } from '../../locale/react';
import { useClientSelector, transportSelection, sameValue } from '../../client/selectors';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted EmptyHero and WorkspacePicker; see PROVENANCE.md. */
import { WorkspaceActions } from '../../workspaces/WorkspaceManager';
import { useContext, useEffect, useEffectEvent, useState, useSyncExternalStore, type ComponentProps, type ReactNode } from 'react';
import type { SessionModelConfig } from '../../../../protocol/app-server/v108';
import type { AppServerClient } from '../../client/app-server';
import type { SessionView } from '../../client/contracts';
import type { ProductHostWorkspaces } from '../../../shared/workspaces/host';
import type { WorkspaceAuthority } from '../../workspaces/authority';
import { sameEndpoint } from '../../../shared/workspaces/endpoint';
import { Menu } from '../../presentation/primitives/Menu';
import { Button } from '@/components/ui/button';
import { IconChevronDownOutline14, IconFolderClose16 } from '../../presentation/primitives/icons';
import { heroShellCss } from '../../presentation/agent/heroShellCss';
import { useModelPreference } from '../model-preference';
import { ComposerDraft } from '../composer/draft';
import { useAttachmentIntake } from '../composer/use-attachment-intake';
import { ComposerContextStack } from '../composer/ComposerContextStack';
import type { ModelPickerState } from '../composer/ModelPicker';
import { AgentControls } from '../agent/AgentControls';
import { AgentComposer } from '../agent/AgentComposer';
import { firstSubmitPort } from './port';
import { sessionCatalog, sessionModelBlock, WorkspaceControls, WorkspacePermission } from './WorkspaceControls';
import { firstSubmissions } from './first-submit';

function passivePermissionUpdate(reason: Message) {
  return reason.key === 'workspace:approval.reading' || reason.key === 'workspace:approval.applying' || reason.key === 'workspace:approval.saved';
}

export function ConversationComposer({ visible = true, client, host, authority, initialWorkspace, workspacePicked, current, preparePublication, draftOwner, binding, active, activeView, context, consumed, intakeCommitted = true }: { visible?: boolean; intakeCommitted?: boolean; draftOwner?: ComposerDraft; authority: WorkspaceAuthority; activeView?: SessionView; binding: string; active?: ComponentProps<typeof AgentComposer>; context?: ReactNode; consumed?: { id: string; sequence: number }; client: AppServerClient; host: ProductHostWorkspaces; initialWorkspace?: string; workspacePicked?: (id: string) => void; current: () => boolean; preparePublication: () => ((id: string) => (() => boolean) | void) }) {
  const tx = useTranslation();
  const manage = useContext(WorkspaceActions);
  const [workspaceId, setWorkspace] = useState(initialWorkspace);
  const [owner, setOwner] = useState(binding);
  const [localDraft] = useState(() => new ComposerDraft());
  const editor = draftOwner ?? localDraft;
  const [intent, setIntent] = useState<SessionModelConfig>();
  const catalog = useSyncExternalStore(authority.subscribeCatalog, authority.getCatalog);
  const [error, setError] = useNotice(), [menu, setMenu] = useState(false);
  const transport = useClientSelector(client, transportSelection, sameValue);
  const preference = useModelPreference(transport.endpoint ?? '');
  const submissions = firstSubmissions(client);
  const flow = useSyncExternalStore(submissions.subscribe, () => activeView ? submissions.session(activeView.id) : submissions.draft(binding));
  const drafting = !flow || flow.phase === 'rejected' || flow.phase === 'discarded';
  const pending = !!flow && !['admitted', 'discarded', 'rejected'].includes(flow.phase);
  useEffect(() => {
    setWorkspace(initialWorkspace);
    if (owner !== binding) { setOwner(binding); setIntent(undefined); setError(''); }
  }, [binding, initialWorkspace]);
  const live = transport.connection === 'connected' && current();
  const opening = !intakeCommitted && activeView?.attachment === 'attached'
    && !active?.active && !activeView.modelMutation && !activeView.snapshot?.shutting_down && !activeView.snapshot?.durability_failure
    && (activeView.observationState === 'attached' || activeView.observationState === 'checkpointLoading' || activeView.observationState === 'subscribePending');
  const connecting = live && activeView?.attachmentIntent === 'wanted' && !activeView.deleting
    && (activeView.attachment === 'attaching' || activeView.passiveHistory === 'observing' || opening);
  const catalogFailed = useEffectEvent((e: unknown) => { if (current()) setError(String(e)); });
  useEffect(() => {
    let alive = true;
    void authority.observe().catch(e => { if (alive) catalogFailed(e); });
    return () => { alive = false; };
  }, [authority, transport.endpoint, transport.authorityRevision]);
  const bound = sameEndpoint(catalog?.endpoint, transport.endpoint);
  const selected = bound ? catalog?.workspaces.find(w => w.id === workspaceId) : undefined;
  const pick = (id: string) => { setWorkspace(id); workspacePicked?.(id); setMenu(false); };
  const chooseModel = (selection: SessionModelConfig) => setIntent(selection);
  const conversationId = activeView?.nodeConversationId ?? activeView?.target?.conversation_id ?? activeView?.snapshot?.conversation_id;
  const conversationIdentity = activeView && conversationId ? { session_id: activeView.id, conversation_id: conversationId } : undefined;
  const receiptAuthority = JSON.stringify([transport.generation, activeView?.target]);
  const intake = useAttachmentIntake(client.attachmentIntakes, JSON.stringify([client.getSnapshot().endpoint, client.getSnapshot().authorityId, binding]), receiptAuthority, receiptAuthority, intakeCommitted || activeView?.passiveHistory === 'observing', conversationIdentity && JSON.stringify(conversationIdentity));
  const hasDraftFiles = useSyncExternalStore(intake.subscribe, intake.snapshot).some(file => file.status === 'draft');
  const composer = (unavailable: boolean, block: () => Message | undefined, requestedModel?: SessionModelConfig, permission?: React.ReactNode, model?: React.ReactNode, modelPicker?: ModelPickerState, submitPending = false) => <AgentComposer submitPending={submitPending} draftOwner={editor} draftIdentity={binding} draftScope={JSON.stringify([transport.endpoint, transport.authorityRevision])} conversationIdentity={conversationIdentity} receiptAuthority={receiptAuthority} modelPicker={modelPicker} onRetainedRemove={flow && (flow.phase === 'paused' || ['failed', 'uncertain'].includes(flow.phase) && flow.failedPhase === 'uploading') ? id => submissions.removeUpload(flow, id) : undefined} onRetainedRecover={flow && ['failed', 'uncertain'].includes(flow.phase) ? retry => { void submissions.recoverUpload(flow, firstSubmitPort(client, host, current, preparePublication), retry); } : undefined} uploadPolicy={client.getSnapshot().capabilities?.upload_policy} intakeOwner={intake} firstSubmission={flow} consumed={active ? consumed : undefined} commandAvailable={active ? id => connecting && (id === 'model' || activeView?.passiveHistory === 'observing') || !active.disabled : id => id === 'model'} onCommand={() => {}} submitDisabled={active ? unavailable : !!block()} active={false}
    permission={permission} model={model} onCancel={() => {}} onUpload={async () => { throw new Error(tx('common:copy.no-session-exists-before-submit')); }} onSend={async () => false}
    onDraftSend={active && !connecting && !hasDraftFiles ? undefined : async (text, files, attachmentIds, submission) => {
      if (activeView) return submissions.submit(binding, { workspaceId: '', text, files, attachmentIds, submission }, firstSubmitPort(client, host, current, preparePublication, true), () => intake.clear(), (files, ids) => intake.restoreDraft(files, ids), activeView.id);
      const blocked = block();
      if (blocked) { if (!passivePermissionUpdate(blocked)) setError(blocked); return false; }
      if (!selected) { setError(message('common:copy.choose-a-host-authorized-registered-workspace-before-submitting')); return false; }
      return submissions.submit(binding, { workspaceId: selected.id, workspaceAuthority: catalog!.authorityId, text, files, attachmentIds, submission, model: requestedModel }, firstSubmitPort(client, host, current, preparePublication), () => intake.clear(), (files, ids) => intake.restoreDraft(files, ids));
    }} {...active} busy={pending || !!active?.busy} disabled={active ? !pending && !connecting && active.disabled : !live || owner !== binding} binding={binding}/>;
  return <div className={heroShellCss.body} data-resident-composer="" role="region" aria-label={active ? tx('common:conversation-composer.conversation-composer') : tx('common:conversation-composer.new-conversation')}>
    {!active && <div className={heroShellCss.headline}><h1 className={heroShellCss.titleGroup}>{tx('common:conversation-composer.what-would-you-like-to-build')}</h1></div>}
    {!active && <div className={heroShellCss.workspaceRow}>
      <Menu open={menu} autoFocus selectedId={selected?.id} onClose={() => setMenu(false)}
        items={[...(bound ? catalog?.workspaces ?? [] : []).map(w => ({ id: w.id, label: w.displayName, icon: <IconFolderClose16 size={16}/> })), ...(bound && manage ? [{id:'add-workspace', label:tx('workspace:workspace-navigation.add-workspace')}] : [])]}
        onSelect={id => { if (id === 'add-workspace' && manage) { setMenu(false); manage({page:'add', select:pick}); } else pick(id); }}
        anchor={<button type="button" className={heroShellCss.workspace} aria-label={tx('common:conversation-composer.choose-workspace')} aria-haspopup="menu" aria-expanded={menu} disabled={!drafting} onClick={() => setMenu(v => !v)}><IconFolderClose16 size={16}/><span className={heroShellCss.workspaceLabel}>{selected?.displayName ?? tx('common:conversation-composer.choose-workspace')}</span><IconChevronDownOutline14 size={12}/></button>}/>
    </div>}
    <ComposerContextStack todo={context} goal={null} queue={null} composer={<WorkspaceControls visible={visible} presentationKey={binding} client={client} host={host} workspaceId={active ? initialWorkspace : workspaceId}>{(source, approval) => {
      // Recent models seed new conversations only while still offered in this
      // Workspace. An explicit draft choice still belongs to that draft.
      const recent = preference && sessionCatalog(source)?.models?.some(model => model.model === preference.model) ? preference : undefined;
      const requestedModel = intent ?? recent;
      const selection = requestedModel ?? (source?.session_models?.kind === 'available' ? source.session_models.default_model : undefined);
      const block = () => approval.block() ?? sessionModelBlock(source, selection);
      const guidance = block();
      // Keep the editor and control seats mounted while initial authority loads.
      // Passive reads never insert temporary copy into the centered layout.
      const preparing = !active && approval.loading;
      const quietControl = (control: ReactNode) => <div className={preparing ? 'invisible' : undefined} aria-hidden={preparing || undefined} inert={preparing || undefined}>{control}</div>;
      return <><AgentControls client={client} view={activeView} navigationCurrent={current} coldSource={source} readingWorkspace={!!initialWorkspace && approval.loading} blocked={pending} draft={active ? undefined : { source, intent: selection, choose: chooseModel, disabled: !drafting }}>{(toolbar, picker, unavailable) => composer(unavailable, block, requestedModel,
        (active ? initialWorkspace : selected) && quietControl(<WorkspacePermission source={source} approval={approval} disabled={active ? pending || !live : !drafting}/>), quietControl(toolbar), picker, !active && !!selected && approval.reading && approval.block()?.key === 'workspace:approval.reading')}
      </AgentControls>{!active && selected && guidance && !passivePermissionUpdate(guidance) && <small role="status">{displayText(tx, guidance)}</small>}</>;
    }}</WorkspaceControls>}/>
    {!active && error && <p role="alert">{error}</p>}
    {flow && (flow.session || activeView) && pending && !['attaching', 'uploading', 'admitting'].includes(flow.phase) && <p className="w-[calc(100%-48px)] max-w-[var(--dsh-composer-card-max-width)] mt-[8px] mx-auto mb-0 text-muted-foreground text-[12px] leading-[18px] wrap-anywhere [&_pre]:whitespace-pre-wrap" role="status" data-first-submission={flow.phase}>{tx(flow.phase === 'paused' ? 'agent:upload.paused' : flow.phase === 'attaching' ? 'common:startup.attaching' : flow.phase === 'uploading' ? 'common:startup.uploading' : flow.phase === 'admitting' ? 'common:startup.admitting' : flow.phase === 'uncertain' ? 'common:startup.uncertain' : flow.failedPhase === 'attaching' ? 'common:startup.attach-failed' : flow.failedPhase === 'uploading' ? 'common:startup.upload-failed' : 'common:startup.admission-failed')}</p>}
    {flow?.error != null && <div className="w-[calc(100%-48px)] max-w-[var(--dsh-composer-card-max-width)] mt-[8px] mx-auto mb-0 text-muted-foreground text-[12px] leading-[18px] wrap-anywhere [&_pre]:whitespace-pre-wrap" role="alert">{activeView && !flow.session ? tx('common:startup.attach-failed') : !flow.session && flow.phase === 'rejected' ? tx('common:conversation-composer.no-session-was-created-correct-the-draft-or-workspace-and-submit') : flow.session ? null : tx('common:conversation-composer.creation-outcome-uncertain-inspect-native-sessions-before-starti')}<details><summary>{tx('common:app.show-details')}</summary><pre>{String(flow.error)}</pre>{flow.session && <p>{tx('common:conversation-composer.session-value-was-created-value-upload-s-committed-inspect-that', { p0: flow.session.id, p1: flow.receipts.length })}</p>}</details></div>}
    {flow?.phase === 'paused' && <Button variant="ghost" onClick={() => void submissions.continueUploads(flow, firstSubmitPort(client, host, current, preparePublication))}>{tx('agent:upload.continue')}</Button>}
    {flow && ['failed', 'uncertain'].includes(flow.phase) && <Button variant="ghost" onClick={() => { if (submissions.discard(flow)) { intake.clear(); const state = editor.snapshot(); if (state) editor.replace(state.incarnation); } }}>{tx('common:conversation-composer.discard-first-submission-draft')}</Button>}
  </div>;
}
