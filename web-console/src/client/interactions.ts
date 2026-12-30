import type { ServerCallbacks } from '../../../protocol/app-server/callbacks';
import { interactionBody, interactionRange, interactionPage, type InteractionPage } from '../../../protocol/app-server/interaction';
import { OutcomeUncertain } from './errors';
import { interactionKey, type ClientView, type SessionView, type ConnectionRequest } from './contracts';
import type { AttachmentTarget, InteractionRef, InteractionResponse, RuntimeClientInteractionHeader } from '../../../protocol/app-server/v108';
import type { SessionLifecycles } from './session-lifecycle/system';
export interface InteractionPort {
  request: ConnectionRequest;
  callbacks: ServerCallbacks;
  state(): Readonly<ClientView>;
  current(generation: number): boolean;
  publish(patch: Partial<Pick<ClientView, 'uncertain' | 'interactionOperations'>>): void;
  target(id: string): AttachmentTarget;
  observe: SessionLifecycles['observe'];
  setSession(id: string, patch: Pick<SessionView, 'selectedInteraction' | 'questionnaireDraftKeys'>): void;
}

export class Interactions {
  constructor(private readonly port: InteractionPort) {}

  pendingInteractions(id: string) {
    const state = this.port.state(), view = state.views[id];
    if (state.connection !== 'connected') return view?.snapshot?.pending_interactions ?? [];
    return view?.target ? this.port.callbacks.headers(view.target.conversation_id) : [];
  }

  interactionBody(id: string, header: RuntimeClientInteractionHeader) {
    const target = this.port.state().views[id]?.target;
    return target ? this.port.callbacks.bodies.get(header, target) : interactionBody(header);
  }

  private reader(id: string, header: RuntimeClientInteractionHeader) {
    const observation = this.port.observe(id);
    if (!observation || !this.port.callbacks.owns(observation.target.conversation_id, header)) throw Error('Interaction is no longer pending.');
    const { target } = observation;
    const current = () => observation.current() && this.port.callbacks.owns(target.conversation_id, header);
    const read = async (offset: number, path: string[] = []) => {
      const chunk = await this.port.request({ method: 'item/interaction/valueRead',
        params: { target, interaction: header.interaction, path, offset, max_bytes: 65_536 } },
      'interaction_value_chunk', undefined, current);
      if (!current()) throw Error('Interaction view was replaced.');
      return interactionRange(chunk, header.interaction, path, offset);
    };
    return { target, read };
  }

  async loadInteractionBody(id: string, header: RuntimeClientInteractionHeader) {
    const { target, read } = this.reader(id, header);
    return this.port.callbacks.bodies.load(header, target, read);
  }

  async nextApprovalPage(id: string, header: RuntimeClientInteractionHeader, page: InteractionPage) {
    if (page.next === undefined) throw Error('Approval input is complete.');
    return interactionPage(await this.reader(id, header).read(page.next), page);
  }

  async answer(id: string, interaction: InteractionRef, response?: InteractionResponse) {
    const key = interactionKey(interaction);
    if (this.port.state().interactionOperations[key]) throw new Error('Response already in flight or uncertain. Refresh authoritative state.');
    const target = this.port.target(id);
    if (!this.port.callbacks.canAnswer(target.conversation_id, interaction)) throw new Error('Interaction is no longer pending.');
    const generation = this.port.state().generation;
    const operation = { sessionId: id, status: 'in-flight' as const };
    this.port.publish({ interactionOperations: { ...this.port.state().interactionOperations, [key]: operation } });
    try {
      await this.port.callbacks.answer(target.conversation_id, interaction, response);
    } catch (error) {
      if (this.port.current(generation) && this.port.state().interactionOperations[key] === operation && !(error instanceof OutcomeUncertain)) {
        const operations = { ...this.port.state().interactionOperations }; delete operations[key];
        this.port.publish({ interactionOperations: operations });
      }
      throw error;
    }
  }
  reconcile(id: string) {
    const { views, interactionOperations } = this.port.state();
    const view = views[id];
    if (!view?.target || view.attachmentIntent !== 'wanted' || view.observationState !== 'following') return;
    const thread = view.target.conversation_id;
    const pending = new Map<string, InteractionRef>();
    const drafts = new Map<string, InteractionRef>();
    const previous = view.questionnaireDraftKeys;
    for (const row of this.port.callbacks.headers(thread)) {
      const key = interactionKey(row.interaction);
      pending.set(key, row.interaction);
      if (row.kind === 'questionnaire') drafts.set(key, previous?.get(key) ?? row.interaction);
    }
    if (previous?.size) {
      for (const row of view.snapshot?.pending_interactions ?? []) {
        if (row.kind !== 'questionnaire') continue;
        const key = interactionKey(row.interaction);
        const existing = previous.get(key);
        if (existing) drafts.set(key, existing);
      }
    }
    const selected = view.selectedInteraction && pending.get(interactionKey(view.selectedInteraction));
    const selectedInteraction = selected ?? pending.values().next().value;
    if (selectedInteraction !== view.selectedInteraction || drafts.size !== (previous?.size ?? 0)
      || [...drafts.keys()].some(key => !previous?.has(key))) {
      this.port.setSession(id, { selectedInteraction, questionnaireDraftKeys: drafts });
    }
    const settled = new Set<string>();
    for (const [key, operation] of Object.entries(interactionOperations)) {
      if (operation.sessionId !== id) continue;
      const ref = pending.get(key);
      if (!ref || this.port.callbacks.canAnswer(thread, ref)) settled.add(key);
    }
    if (settled.size) this.settled(settled);
  }

  /** Native settlement or removal ends local evidence of those interactions. */
  settled(keys: ReadonlySet<string>) {
    const state = this.port.state();
    this.port.publish({ interactionOperations: Object.fromEntries(Object.entries(state.interactionOperations).filter(([key]) => !keys.has(key))),
      uncertain: state.uncertain.filter(value => !value.interactionKey || !keys.has(value.interactionKey)) });
  }
}
