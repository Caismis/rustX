import type { CodeModeChild } from './v107.ts';

type Peer = { name: string; session_id: string; may: 'start' | 'reply' };
type Author = { kind: 'human' | 'session' | 'other'; session_id?: string };
type Answer = { text: string; at: number; author: Author | null; truncated?: boolean };
type PeerResult =
  | { type: 'list'; sessions: Peer[] }
  | { type: 'answer'; state: 'idle' | 'working'; answers: Answer[] }
  | { type: 'send'; as: 'message' | 'reply'; message_id: string; session_id: string; delivery: 'queued' | 'accepted' | 'steered' };

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function peer(value: unknown): value is Peer {
  return record(value) && typeof value.name === 'string' && typeof value.session_id === 'string'
    && (value.may === 'start' || value.may === 'reply');
}

function answer(value: unknown): value is Answer {
  if (!record(value) || typeof value.text !== 'string' || typeof value.at !== 'number'
    || !Number.isFinite(new Date(value.at).getTime())
    || (value.truncated !== undefined && typeof value.truncated !== 'boolean')) return false;
  const author = value.author;
  return author === null || (record(author) && (author.kind === 'human' || author.kind === 'session' || author.kind === 'other')
    && (author.session_id === undefined || typeof author.session_id === 'string'));
}

export function peerResult(child: CodeModeChild): PeerResult | undefined {
  if (child.state.type !== 'settled' || child.state.status.type !== 'success') return;
  const content = child.result?.content?.[0];
  if (content?.type !== 'json' || !record(content.value)) return;
  const { sessions, answers, state, delivery, as, message_id, session_id } = content.value;
  switch (child.tool_id) {
    case 'native.session__list':
      if (Array.isArray(sessions) && sessions.every(peer)) return { type: 'list', sessions };
      break;
    case 'native.session__answer':
      if ((state === 'idle' || state === 'working') && Array.isArray(answers) && answers.every(answer)) {
        return { type: 'answer', state, answers };
      }
      break;
    case 'native.session__send':
      if ((delivery === 'accepted' || delivery === 'queued' || delivery === 'steered')
        && (as === 'message' || as === 'reply') && typeof message_id === 'string' && typeof session_id === 'string') {
        return { type: 'send', as, message_id, session_id, delivery };
      }
  }
}
