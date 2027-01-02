import type { AttachmentTarget, SessionInputTarget } from './v109.ts';

/** Whether two attachment targets name the same attachment in every domain:
 * Session, Conversation, runtime incarnation and attachment. An absent
 * target names no attachment, so it never equals another. */
export function sameTarget(left: AttachmentTarget | undefined, right: AttachmentTarget | undefined): boolean {
  return left !== undefined && right !== undefined
    && left.node_id === right.node_id
    && left.session_id === right.session_id
    && left.conversation_id === right.conversation_id
    && left.runtime_incarnation === right.runtime_incarnation
    && left.attachment_id === right.attachment_id;
}

export function inputTarget({session_id, node_id, conversation_id}: SessionInputTarget): SessionInputTarget {
  return {session_id, node_id, conversation_id};
}

export function sameInputTarget(left: SessionInputTarget | undefined, right: SessionInputTarget): boolean {
  return !!left && left.session_id === right.session_id && left.node_id === right.node_id && left.conversation_id === right.conversation_id;
}
