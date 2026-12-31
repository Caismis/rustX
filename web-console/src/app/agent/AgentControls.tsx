import { actionError } from '../../bindings/action-error';
import { message } from '../../locale/translation';
import { useTranslation, useNotice } from '../../locale/react';
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { sourceObservation } from '../../../../protocol/app-server/source-observation';
import type { SourceFieldPage, CheckpointPage, ModelCatalogView, SessionModelConfig, SourceSettings } from '../../../../protocol/app-server/v108';
import { AppServerClient } from '../../client/app-server';
import { isOutcomeUncertain } from '../../client/errors';
import type { SessionView } from '../../client/contracts';
import { sameTarget } from '../../../../protocol/app-server/attachment-identity';
import type { ModelPickerState } from '../composer/ModelPicker';
import { ModelSelect } from '../../presentation/agent/ModelSelect';
import { Toast } from '../../presentation/primitives/Toast';
import { IconWarningOutline16 } from '../../presentation/primitives/icons';
import { catalogAdmits, catalogChoices, intentProfile, nextModelSelection, selectionChanges } from '../../bindings/model-catalog';
import type { ModelSelectionIntent } from '../../presentation/agent/ModelSelect';
import { selectSessionModel } from '../model-preference';

/** Catalog reads follow the attachment. While connecting, display client-owned
 * intent; after apply, native confirmation unlocks dependent sends. */
export function AgentControls({ client, view, navigationCurrent, draft, coldSource, readingWorkspace, blocked: pending = false, children }: { children?: (toolbar: ReactNode, picker: ModelPickerState, unavailable: boolean) => ReactNode; client: AppServerClient; view?: SessionView; navigationCurrent?: () => boolean; coldSource?: SourceSettings; readingWorkspace?: boolean; blocked?: boolean; draft?: { source?: SourceSettings; intent?: SessionModelConfig; choose: (selection: SessionModelConfig) => void; disabled: boolean } }) {
  const tx = useTranslation();
 const [sourcePage,setSourcePage] = useState<SourceFieldPage>();
 const [sourceCatalog,setSourceCatalog] = useState<ModelCatalogView>();
 const [catalogPage,setCatalogPage] = useState<CheckpointPage>();
 const [catalog, setCatalog] = useState<ModelCatalogView>();
 const [originalModel, setOriginalModel] = useState<{scope:object;revision?:string|null;value:Awaited<ReturnType<AppServerClient['reads']['modelRead']>>}>();
 const [busy, setBusy] = useState(false), [error, setError] = useNotice(), [blocked, setBlocked] = useState(true);
 const [selectionError, setSelectionError] = useNotice(), [toastSequence, setToastSequence] = useState(0);
 const root = useRef<HTMLDivElement>(null);
 const guard = useRef(false), epoch = useRef(0), sourceEpoch = useRef(0);
 const mounted = useRef(true), selection = useRef<{ scope: object } | undefined>(undefined);
 useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
 const generation = client.getSnapshot().generation;
 const target = view?.target;
 const scope = useMemo(() => ({}), [view?.id, generation, target?.session_id, target?.conversation_id, target?.runtime_incarnation, target?.attachment_id]);
 const currentScope = useRef(scope); currentScope.current = scope;
 const connecting = (view?.attachment === 'attaching' || view?.passiveHistory === 'observing') && view.attachmentIntent === 'wanted' && !view.deleting && client.getSnapshot().connection === 'connected';
 const workspaceModels = coldSource?.session_models?.kind === 'available' ? coldSource.session_models : undefined;
 const coldCatalog = connecting ? workspaceModels : undefined;
 const coldError = connecting && coldSource?.session_models?.kind === 'unavailable' ? coldSource.session_models.diagnostic : undefined;
 const queued = view?.modelIntent;
 const admission = view?.attachmentObservation;
 const attached = !!view && client.isAttachmentControlCurrent(view.id, admission);
 const current = (at: number) => {
   const live = client.getSnapshot(), owned = live.views[view!.id];
   return mounted.current && currentScope.current === scope && epoch.current === at && live.generation === generation && sameTarget(owned?.target, target)
     && owned?.attachmentIntent === 'wanted' && !owned.deleting;
 };
 const read = async (at: number, previous?: CheckpointPage) => {
   if (!target || !current(at)) return;
   const selecting = selection.current?.scope === scope;
   const result = await client.reads.modelCatalogRead(target,()=>current(at),previous);
   if (!current(at)) return;
   const latest = client.getSnapshot().views[view!.id];
   const repair = latest.modelMutation || latest.modelIntent?.phase === 'failed' && latest.snapshot?.model_status?.body_deferred;
   const repaired = repair && !selecting ? await client.repairAgentModel(view!.id) : undefined;
   if (!current(at)) return;
   const observed = client.getSnapshot().views[view!.id];
   if (observed?.snapshot?.model_status?.body_deferred && !selecting) {
     const revision = observed.snapshot.model_status.binding_revision;
     const value = repaired && repaired.revision === revision ? repaired.model : await client.reads.modelRead(target, () => current(at));
     if (!current(at)) return;
     setOriginalModel({scope,revision,value});
   }
   setCatalog(result.catalog); setCatalogPage(result.page); setProfileOffsets({});
   if (!selecting) setError('');
   setBlocked(false);
 };
 const load = (refresh = false) => {
   if (!attached || guard.current || !refresh && catalog && !blocked) return;
   const at = epoch.current; guard.current = true; setBusy(true); setBlocked(true);
   void read(at).catch(cause => { if (current(at)) setError(actionError(cause)); }).finally(() => { if (current(at)) { guard.current = false; setBusy(false); } });
 };
 useEffect(() => { setCatalog(undefined); setCatalogPage(undefined); setOriginalModel(undefined); }, [scope]);
 useEffect(() => {
   ++epoch.current; setBlocked(true); setBusy(false); setError(''); setSelectionError(''); guard.current = false;
   if(!draft&&view?.observationState!=='checkpointLoading'&&view?.observationState!=='subscribePending')load(true);
   return () => { ++epoch.current; };
 }, [scope, view?.snapshot?.resources?.revision, view?.snapshot?.model_status?.binding_revision]);
 useEffect(()=>{if(!draft&&view?.observationState==='following'&&blocked)load();},[view?.observationState]);
 const mutate = async (requested: SessionModelConfig) => {
   if (pending || guard.current || blocked || busy || !attached || selection.current?.scope === scope) return false;
   const owner = { scope }; selection.current = owner;
   const owns = () => {
     const live = client.getSnapshot(), owned = live.views[view!.id];
     return mounted.current && currentScope.current === scope && selection.current === owner && live.generation === generation
       && sameTarget(owned?.target, target) && owned?.attachmentIntent === 'wanted' && !owned.deleting;
   };
   const at = epoch.current; guard.current = true; setBusy(true); setBlocked(true); setError(''); setSelectionError('');
   try {
     await selectSessionModel(client, view!.id, requested);
     if (!owns()) return false;
     const confirmed = await client.repairAgentModel(view!.id);
     if (!owns() || !confirmed) return false;
     if (current(at)) setBlocked(false);
     const status = client.getSnapshot().views[view!.id].snapshot?.model_status;
     if (status?.body_deferred && status.binding_revision === confirmed.revision) setOriginalModel({ scope, revision: confirmed.revision, value: confirmed.model });
     return true;
   }
   catch (cause) { if (owns()) { const notice = isOutcomeUncertain(cause) ? message('agent:copy.outcome-uncertain-no-replay-reconnect-and-reread-authority-before-continuing') : message('agent:copy.value-reread-authority-before-continuing', { p0: actionError(cause) }); setError(notice); setSelectionError(notice); setToastSequence(sequence => sequence + 1); } }
   finally { if (selection.current === owner) selection.current = undefined; if (epoch.current === at) { guard.current = false; setBusy(false); } }
 };
 const modelStatus = view?.snapshot?.model_status;
 const hasOriginalModel = !!modelStatus?.body_deferred && originalModel?.scope === scope && originalModel.revision === modelStatus?.binding_revision;
 const confirmedModel = hasOriginalModel ? originalModel.value : !modelStatus?.body_deferred ? view?.snapshot?.model : undefined;
 const lastModel = useRef<{scope:object;value:NonNullable<typeof confirmedModel>} | undefined>(undefined);
 if (confirmedModel) lastModel.current = { scope, value: confirmedModel };
 const model = confirmedModel ?? (modelStatus?.body_deferred && lastModel.current?.scope === scope ? lastModel.current.value : undefined);
 const configured = (queued?.phase !== 'failed' ? queued?.config : undefined) ?? (model?.configured ?? (!modelStatus?.body_deferred && view?.settings ? view.settings.model ?? workspaceModels?.default_model : undefined));
 const source = draft?.source ?? coldSource;
 const sourceChoices = draft?.source?.session_models?.kind === 'available' ? draft.source.session_models.catalog : coldCatalog?.catalog;
 const choices = useMemo(() => sourceCatalog ?? (sourceChoices ? {models:(sourceChoices.models??[]).slice(0,32)} : catalog), [sourceCatalog, sourceChoices, catalog]);
 const [profileOffsets, setProfileOffsets] = useState<Record<string, number>>({});
 const modelChoices = catalogChoices(choices).map((choice, index) => {
   if (sourceChoices || !catalogPage || !target || !attached) return choice;
   const domain = `${catalogPage.domain}.${catalogPage.items[index].offset}.profiles`;
   const frontier = catalogPage.collections?.find(row => row.domain === domain);
   if (!frontier || Number(frontier.total) <= choice.profiles.length) return choice;
   const end = (profileOffsets[domain] ?? 0) + choice.profiles.length;
   const offset = end < Number(frontier.total) ? end : 0;
   return {...choice, nextProfiles: async () => {
     if (guard.current || blocked) return;
     const at = epoch.current;
     guard.current = true; setBusy(true);
     try {
       const profiles = await client.reads.modelProfilesRead(target, () => current(at), catalogPage, domain, offset);
       if (!current(at)) return;
       setCatalog({ models: choices!.models!.map((row, position) => position === index ? {...row, profiles} : row) });
       setProfileOffsets(previous => ({...previous, [domain]: offset}));
       setError('');
     } catch (cause) { if (current(at)) setError(actionError(cause)); }
     finally { if (epoch.current === at) { guard.current = false; setBusy(false); } }
   }};
 });
 const draftError = draft?.source?.session_models?.kind === 'unavailable' ? draft.source.session_models.diagnostic : undefined;
 const disabled = pending || !attached && !connecting || !!queued && queued.phase !== 'failed' && !connecting;
 const selected = draft ? draft.intent : configured;
 const currentModel = selected?.model;
 const currentProfile = selected?.profile ?? undefined;
 const effectiveProfile = !draft && !queued && model?.unavailable == null && model?.effective?.model === currentModel ? model?.effective?.profile ?? undefined : undefined;
 const opening = connecting || view?.observationState === 'attached' || view?.observationState === 'checkpointLoading';
 const resolving = !draft && !model && (opening && (!currentModel || !currentProfile && readingWorkspace)
   || !!modelStatus?.body_deferred && blocked && !error);
 const displayProfile = effectiveProfile ?? (!draft && !model && !currentProfile && opening
   ? workspaceModels?.catalog.models?.find(row => row.model === currentModel)?.defaultProfile ?? undefined : undefined);
 const choose = async (intent: ModelSelectionIntent) => {
   if (!catalogAdmits(choices, intent.model, intentProfile(intent))) return false;
   if (!draft && attached && modelStatus?.body_deferred && !hasOriginalModel) return false;
   if (draft && !selectionChanges(selected?.model, selected?.profile ?? undefined, intent)) return true;
   const selection = nextModelSelection(selected, intent);
   if (draft) { draft.choose(selection); return true; }
   if (connecting) {
     if (view?.passiveHistory === 'observing') {
       if (!navigationCurrent?.()) return false;
       try {
         await Promise.all([client.ensureAttached(view.id, navigationCurrent), selectSessionModel(client, view.id, selection)]);
       } catch (cause) {
         if (navigationCurrent()) setSelectionError(actionError(cause));
         return false;
       }
     } else void selectSessionModel(client, view!.id, selection).catch(() => {});
     return true;
   }
   return !!await mutate(selection);
 };
 const sourceTotal = source && sourceObservation(source)?.collections.find(row=>row.field==='session_models')?.total;
 const removed = view?.passiveHistory === 'observing' && !!view.settings && !view.settings.session_config
   && (coldSource?.session_models?.kind === 'unavailable' || !!currentModel && !!coldCatalog
     && Number(sourceTotal ?? 0) <= (coldCatalog.catalog.models?.length ?? 0)
     && !catalogAdmits(coldCatalog.catalog, currentModel, currentProfile));
 const unavailable = modelStatus?.available === false || removed;
 const sourceOffset = sourcePage?.next_offset ?? (sourcePage ? undefined : sourceTotal != null && Number(sourceTotal)>32 ? 32 : undefined);
 useEffect(()=>{++sourceEpoch.current;setSourcePage(undefined);setSourceCatalog(undefined);return()=>{++sourceEpoch.current;};},[source]);
 const nextSourcePage = source && sourceOffset != null ? async () => {
   if(guard.current)return;const at=epoch.current,sourceAt=sourceEpoch.current,owned=source;guard.current=true;setBusy(true);
   const currentSource=()=>epoch.current===at && sourceEpoch.current===sourceAt && client.getSnapshot().generation===generation;
   try {const result=await client.reads.sourceModelCatalogRead(owned,currentSource,sourceOffset);if(currentSource()){setSourcePage(result.page);setSourceCatalog(result.catalog);}}
   catch(cause){if(currentSource())setError(actionError(cause));}
   finally{if(epoch.current===at){guard.current=false;setBusy(false);}}
 } : undefined;
 const nextPage = catalogPage?.next_offset != null && attached ? async () => {
   if(guard.current)return;guard.current=true;setBusy(true);const at=epoch.current;
   try {await read(at,catalogPage);}catch(cause){if(current(at))setError(actionError(cause));}finally{if(epoch.current===at){guard.current=false;setBusy(false);}}
 } : undefined;
 const picker: ModelPickerState = { nextPage: sourceChoices ? nextSourcePage : nextPage, choices: modelChoices, current: currentModel, profile: currentProfile, effectiveProfile,
   disabled: draft ? draft.disabled || !choices : disabled || (connecting ? !coldCatalog : blocked), loading: draft ? !draft.source : connecting ? !coldSource : busy && !catalog,
   error: draft ? draftError : queued?.error ?? coldError ?? (view?.modelMutation?.status === 'uncertain' ? tx('agent:copy.outcome-uncertain-no-replay-reconnect-and-reread-authority-before-continuing') : error), choose };
 const toolbar = <div ref={root} className="agent-control"><ModelSelect binding={JSON.stringify([generation, view?.id, target, draft?.source?.target])} choices={picker.choices}
   current={picker.current} profile={picker.profile} effectiveProfile={displayProfile} resolving={resolving} disabled={draft ? draft.disabled || !choices : disabled} loading={draft ? !draft.source : connecting ? !coldSource : blocked} error={picker.error} load={load}
   choose={choose} nextPage={picker.nextPage}/>
   {!draft && unavailable && <p role="status">{tx('common:activity.model-unavailable')}</p>}
 </div>;
 return <>{children ? children(toolbar, picker, unavailable) : toolbar}{draftError && <p role="alert">{draftError}</p>}{selectionError && <Toast key={toastSequence} text={selectionError} holdMs={6000} icon={<IconWarningOutline16 />} anchor={root.current?.closest<HTMLElement>('[data-composer-card]') ?? null} onDone={() => setSelectionError('')}/>}</>;
}
