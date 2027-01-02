import { sameTarget } from '../../../protocol/app-server/attachment-identity';
import { isOutcomeUncertain } from './errors';
import type { AttachmentTarget, SessionModelConfig, SessionModelView } from '../../../protocol/app-server/v110';
import type { SessionLifecycles } from './session-lifecycle/system';
import type { ClientView, ConnectionRequest, SessionView } from './contracts';

function matchesChoice(model: SessionModelView, choice: SessionModelConfig) {
  return model.configured.model === choice.model
    && (model.configured.profile ?? undefined) === (choice.profile ?? undefined);
}

function confirmsFailedChoice(view: SessionView, model: SessionModelView | null | undefined) {
  return view.modelIntent?.phase === 'failed' && view.snapshot?.model_status?.available !== false
    && !!model?.effective && !model.unavailable && matchesChoice(model, view.modelIntent.config);
}

/** What Session model selection reads from and writes to its client. */
export interface ModelSelectionPort {
  request: ConnectionRequest;
  state(): Readonly<ClientView>;
  current(generation: number): boolean;
  setSession(id: string, patch: Partial<Pick<SessionView, 'modelIntent' | 'modelMutation'>>): void;
  target(id: string): AttachmentTarget;
  observe: SessionLifecycles['observe'];
  epoch(id: string): number | undefined;
  waitForAttachment(id: string, current: () => boolean): Promise<void>;
  refresh(id: string): Promise<void>;
  modelRead(target: AttachmentTarget, current: () => boolean): Promise<SessionModelView | undefined>;
}

/** Session model selection: the client-owned choice made while a Session's
 * resources initialize, native model mutations and their authoritative
 * reconciliation. A mutation response alone never confirms a model. */
export class ModelSelection {
  constructor(private readonly port: ModelSelectionPort) {}
  private modelPreparations = new Map<string, { work: Promise<SessionModelConfig>; retire: () => void }>();
  /** Client-owned selection while native resources initialize. Last unsent choice
   * wins; the existing native mutation and authoritative reread still own apply. */
  prepareAgentModel(id: string, config: SessionModelConfig) {
    const view = this.port.state().views[id];
    if (view?.attachment !== 'attaching' || view.attachmentIntent !== 'wanted' || view.deleting)
      return Promise.reject(new Error('Conversation is no longer connecting.'));
    this.port.setSession(id, { modelIntent: { config, phase: 'waiting' } });
    const previous = this.modelPreparations.get(id);
    if (previous) return previous.work;
    let live = true;
    const generation = this.port.state().generation, epoch = this.port.epoch(id);
    const current = () => live && this.port.current(generation) && this.port.epoch(id) === epoch
      && this.port.state().views[id]?.attachmentIntent === 'wanted' && !this.port.state().views[id]?.deleting;
    const work = (async () => {
      try {
        await this.port.waitForAttachment(id, current);
        if (!current()) throw new Error('Model selection retired with its connection.');
        const selection = this.port.state().views[id].modelIntent!.config;
        this.port.setSession(id, { modelIntent: { config: selection, phase: 'applying' } });
        await this.setAgentModel(id, selection);
        if (!current()) throw new Error('Model selection retired with its connection.');
        if (!await this.repairAgentModel(id)) throw new Error('Model selection retired with its connection.');
        if (!current()) throw new Error('Model selection retired with its connection.');
        this.port.setSession(id, { modelIntent: undefined });
        return selection;
      } catch (error) {
        const intent = this.port.state().views[id]?.modelIntent;
        if (current() && intent) this.port.setSession(id, { modelIntent: { ...intent, phase: 'failed', error: String(error) } });
        throw error;
      }
    })();
    this.modelPreparations.set(id, { work, retire: () => { live = false; } });
    void work.finally(() => { if (this.modelPreparations.get(id)?.work === work) this.modelPreparations.delete(id); }).catch(() => {});
    return work;
  }
  /** Transport continuation guard, not Session model authority. A successful
   * mutation response alone cannot enable a dependent Send. */
  async setAgentModel(id: string, config: SessionModelConfig, recoverCarriedAuxiliary = false) {
    const target = this.port.target(id), generation = this.port.state().generation;
    if (this.port.state().views[id].modelMutation) throw new Error('Reread native model state before another mutation.');
    const operation = { generation, status: 'in-flight' as const };
    const current = () => this.port.current(generation) && sameTarget(this.port.state().views[id]?.target, target)
      && this.port.state().views[id]?.modelMutation === operation;
    const intent = this.port.state().views[id]?.modelIntent;
    this.port.setSession(id, {
      modelMutation: operation,
      ...(intent?.phase === 'failed' ? { modelIntent: { phase: intent.phase, config } } : {}),
    });
    try {
      const hasExplicitAuxiliary = config.auxiliary?.mode === 'explicit';
      await this.port.request({ method: 'session/setModel', params: {
        target, config, ...(recoverCarriedAuxiliary && hasExplicitAuxiliary ? { recover_unavailable_auxiliary: true } : {}),
      } }, 'model_set');
      if (!current()) return;
      this.port.setSession(id, { modelMutation: { generation, status: 'acknowledged', config } });
    } catch (error) {
      if (this.port.state().views[id]?.modelMutation === operation) this.port.setSession(id, {
        modelMutation: { generation, status: isOutcomeUncertain(error) ? 'uncertain' : 'acknowledged' },
        ...(intent?.phase === 'failed' ? { modelIntent: { phase: intent.phase, config, error: String(error) } } : {}),
      });
      throw error;
    }
  }
  private repairs = new WeakMap<NonNullable<SessionView['modelMutation']>, ReturnType<ModelSelection['reread']>>();

  async repairAgentModel(id: string) {
    const view = this.port.state().views[id], operation = view?.modelMutation;
    if (operation?.status === 'in-flight' || !view?.target || !this.port.observe(id)) return;
    if (!operation) return this.reread(id, view, view.target);
    const pending = this.repairs.get(operation);
    if (pending) return pending;
    const work = this.reread(id, view, view.target);
    this.repairs.set(operation, work);
    try { return await work; }
    finally { this.repairs.delete(operation); }
  }

  private async reread(id: string, view: SessionView, target: AttachmentTarget) {
    const generation = this.port.state().generation, operation = view.modelMutation, intent = view.modelIntent;
    const owned = () => {
      const latest = this.port.state().views[id];
      return this.port.current(generation) && sameTarget(latest?.target, target)
        && latest.attachmentIntent === 'wanted' && !latest.deleting
        && latest.modelMutation === operation && latest.modelIntent === intent;
    };
    await this.port.refresh(id);
    while (owned()) {
      const latest = this.port.state().views[id];
      if (latest.observationState !== 'following') throw new Error('Reread native model state before sending.');
      const snapshot = latest.snapshot, revision = snapshot?.model_status?.binding_revision;
      let model: SessionModelView | undefined;
      try { model = snapshot?.model_status?.body_deferred ? await this.port.modelRead(target, owned) : snapshot?.model ?? undefined; }
      catch (error) {
        if (!owned()) return;
        if (this.port.state().views[id].snapshot?.model_status?.binding_revision !== revision) continue;
        throw error;
      }
      if (!owned()) return;
      const observed = this.port.state().views[id];
      if (observed.snapshot?.model_status?.binding_revision !== revision) continue;
      if (observed.observationState !== 'following' || !model)
        throw new Error('Reread native model state before sending.');
      if (operation?.config && !matchesChoice(model, operation.config)) {
        this.port.setSession(id, { modelMutation: { generation, status: 'acknowledged' } });
        throw new Error('Selected model has not been confirmed. Reread model configuration before sending.');
      }
      const confirmed = confirmsFailedChoice(observed, model);
      if (operation || confirmed) this.port.setSession(id, { modelMutation: undefined, ...(confirmed ? { modelIntent: undefined } : {}) });
      return { model, revision };
    }
  }
  reconcile(id: string) {
    const { views, generation } = this.port.state();
    const view = views[id], mutation = view.modelMutation;
    if (mutation && mutation.generation !== generation) {
      this.port.setSession(id, { modelMutation: undefined });
      return;
    }
    if (mutation && (mutation.status !== 'acknowledged' || mutation.config || this.repairs.has(mutation))) return;
    if (view.observationState === 'following' && !view.snapshot?.model_status?.body_deferred
      && confirmsFailedChoice(view, view.snapshot?.model)) {
      this.port.setSession(id, { modelIntent: undefined, modelMutation: undefined });
    }
  }
  /** The selection a pending preparation will apply before a send. */
  preparation(id: string) { return this.modelPreparations.get(id)?.work; }
  /** A released Session keeps no preparation. */
  release(id: string) { this.modelPreparations.get(id)?.retire(); this.modelPreparations.delete(id); }
  /** A lost connection retires every preparation. */
  disconnect() { for (const pending of this.modelPreparations.values()) pending.retire(); this.modelPreparations.clear(); }
}
