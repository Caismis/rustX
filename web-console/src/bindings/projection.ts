import type { RuntimeClientSnapshot } from '../../../protocol/app-server/v108';
import type { SessionView } from '../client/contracts';
/** Select only canonical snapshot messages. Streaming is a separately labelled
 * server projection and disappears when its canonical identity is committed. */
export function conversation(snapshot: Pick<RuntimeClientSnapshot, 'messages' | 'attempt'>) {
  const messages = snapshot.messages;
  const inFlight = snapshot.attempt?.in_flight;
  return { messages, streaming: inFlight && !!snapshot.attempt && ['admitted','running'].includes(snapshot.attempt.phase.type) && !messages.some(message => message.id === inFlight.message_id) ? inFlight : undefined };
}
export const activeAttempt = (snapshot?: RuntimeClientSnapshot) => !!snapshot?.attempt && ['admitted','running'].includes(snapshot.attempt.phase.type);
/** Product guard, not execution authority. Acknowledged MessageIds close the
 * projection gap until native pending/canonical observations reconcile them. */
export function executionIdle(view?: Pick<SessionView, 'snapshot' | 'submissions'>): boolean {
  return !!view?.snapshot && !activeAttempt(view.snapshot)
    && !view.snapshot.inbound.pending?.length && !view.submissions?.length;
}
/** A destructive lineage switch also needs a resolved inbound transport frontier.
 * Neither request ownership nor acknowledged evidence is browser queue authority. */
export function lineageSwitchSafe(view?: SessionView): boolean {
  return view?.attachment === 'attached' && view.attachmentIntent === 'wanted'
    && executionIdle(view) && !view.inboundRequests && !view.modelMutation;
}
export function canActivateHistory(view?: SessionView): boolean {
  return view?.passiveHistory === 'observing' && view.attachmentIntent === 'wanted'
    && !!view.nodeId && !!view.nodeConversationId && !view.deleting && !view.error
    && !view.submissions?.length && !view.inboundRequests && !view.modelMutation;
}
export const json = (value: unknown) => JSON.stringify(value, null, 2) ?? 'undefined';
